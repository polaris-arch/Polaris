import Darwin
import UIKit
import UniformTypeIdentifiers

typealias PolarisDocumentReply = @convention(c) (UInt, UInt8, UnsafePointer<CChar>?) -> Void

enum PolarisDocumentOperation: UInt8 {
    case backup = 1, subscription = 2, export = 4, taildrop = 5
}

@MainActor
final class PolarisDocumentTransfer: NSObject, UIDocumentPickerDelegate, UIAdaptivePresentationControllerDelegate {
    private let operation: PolarisDocumentOperation
    private let path: URL
    private let byteLimit: UInt64
    private let reply: PolarisDocumentReply
    private let context: UInt
    private weak var picker: UIDocumentPickerViewController?
    private var settled: (() -> Void)?
    private var transferring = false
    private var interrupted = false
    private var exportDirectory: URL?

    init(operation: PolarisDocumentOperation, path: String, byteLimit: UInt64,
         context: UInt, reply: @escaping PolarisDocumentReply, settled: @escaping () -> Void) {
        self.operation = operation
        self.path = URL(fileURLWithPath: path, isDirectory: false)
        self.byteLimit = byteLimit
        self.context = context
        self.reply = reply
        self.settled = settled
    }

    func show(in owner: PolarisSceneContent, presenter: UIViewController? = nil) {
        if operation != .export {
            // The old import offers an all-files alternative. Rust still
            // validates the format and size for the selected feature.
            show(UIDocumentPickerViewController(forOpeningContentTypes: [.item], asCopy: false), in: presenter ?? owner)
            return
        }
        // Keep the finished file alive until the system completes even if the
        // Rust user of this request is canceled and releases their own staging.
        let source = path
        DispatchQueue.global(qos: .userInitiated).async {
            let directory = FileManager.default.temporaryDirectory.appendingPathComponent(
                "polaris-export-" + UUID().uuidString, isDirectory: true
            )
            let export = directory.appendingPathComponent(source.lastPathComponent, isDirectory: false)
            let copied = Result {
                try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: false,
                                                        attributes: [.posixPermissions: 0o700])
                try FileManager.default.copyItem(at: source, to: export)
            }
            DispatchQueue.main.async {
                guard self.settled != nil, owner.canPresentPolarisDocument, case .success = copied else {
                    try? FileManager.default.removeItem(at: directory)
                    self.finish(2)
                    return
                }
                self.exportDirectory = directory
                self.show(UIDocumentPickerViewController(forExporting: [export], asCopy: true), in: owner)
            }
        }
    }

    private func show(_ controller: UIDocumentPickerViewController, in owner: UIViewController) {
        controller.delegate = self
        controller.allowsMultipleSelection = operation == .taildrop
        controller.modalPresentationStyle = .fullScreen
        controller.presentationController?.delegate = self
        picker = controller
        owner.present(controller, animated: true)
    }

    func interrupt() {
        // Keep Rust's staging lease through an already running scoped copy.
        if transferring {
            interrupted = true
        } else {
            picker?.dismiss(animated: false)
            finish(4)
        }
    }

    func documentPicker(_ controller: UIDocumentPickerViewController, didPickDocumentsAt urls: [URL]) {
        guard settled != nil, !transferring, picker === controller else { return }
        if operation == .taildrop {
            copyTaildropSelection(urls)
            return
        }
        guard urls.count == 1, let source = urls.first else { finish(2); return }
        if operation == .export {
            finish(1)
            return
        }
        guard source.isFileURL else { finish(2); return }
        transferring = true
        let destination = path
        let maxBytes = byteLimit
        DispatchQueue.global(qos: .userInitiated).async {
            let status = Self.copySelection(source, to: destination, maxBytes: maxBytes)
            let name = source.lastPathComponent
            DispatchQueue.main.async {
                if self.interrupted { self.finish(4) }
                else { self.finish(status, name: status == 1 ? name : nil) }
            }
        }
    }

    private func copyTaildropSelection(_ sources: [URL]) {
        guard !sources.isEmpty, sources.allSatisfy({ $0.isFileURL }) else { finish(2); return }
        guard UInt64(sources.count) <= byteLimit else { finish(5); return }
        transferring = true
        let directory = path
        DispatchQueue.global(qos: .userInitiated).async {
            var status: UInt8 = 1
            for (index, source) in sources.enumerated() {
                let destination = directory.appendingPathComponent(String(index), isDirectory: false)
                status = Self.copySelection(source, to: destination, maxBytes: UInt64(Int64.max))
                if status != 1 { break }
            }
            let names: String?
            if status == 1, let encoded = try? JSONEncoder().encode(sources.map({ $0.lastPathComponent })) {
                names = String(data: encoded, encoding: .utf8)
            } else {
                names = nil
            }
            let result: UInt8 = status == 1 && names == nil ? 2 : status
            DispatchQueue.main.async {
                if self.interrupted { self.finish(4) }
                else { self.finish(result, name: names) }
            }
        }
    }

    func documentPickerWasCancelled(_ controller: UIDocumentPickerViewController) {
        if picker === controller && !transferring { finish(0) }
    }

    func presentationControllerDidDismiss(_ presentationController: UIPresentationController) {
        if picker === presentationController.presentedViewController && !transferring { finish(0) }
    }

    private func finish(_ status: UInt8, name: String? = nil) {
        guard let settled else { return }
        self.settled = nil
        if let exportDirectory {
            try? FileManager.default.removeItem(at: exportDirectory)
        }
        if let name { name.withCString { reply(context, status, $0) } }
        else { reply(context, status, nil) }
        settled()
    }

    private nonisolated static func copySelection(_ source: URL, to destination: URL, maxBytes: UInt64) -> UInt8 {
        let scoped = source.startAccessingSecurityScopedResource()
        defer { if scoped { source.stopAccessingSecurityScopedResource() } }

        var coordinationError: NSError?
        var status: UInt8 = 2
        NSFileCoordinator(filePresenter: nil).coordinate(
            readingItemAt: source, options: .withoutChanges, error: &coordinationError
        ) { coordinated in
            let descriptor = Darwin.open(coordinated.path, O_RDONLY | O_NOFOLLOW | O_NONBLOCK)
            guard descriptor >= 0 else { return }
            let input = FileHandle(fileDescriptor: descriptor, closeOnDealloc: true)
            var stats = stat()
            guard fstat(descriptor, &stats) == 0, stats.st_mode & mode_t(S_IFMT) == mode_t(S_IFREG), stats.st_size >= 0 else { return }
            guard UInt64(stats.st_size) <= maxBytes else { status = 3; return }

            let file = Darwin.open(destination.path, O_WRONLY | O_CREAT | O_EXCL | O_NOFOLLOW, 0o600)
            guard file >= 0 else { return }
            let output = FileHandle(fileDescriptor: file, closeOnDealloc: true)
            do {
                var remaining = maxBytes
                while let piece = try input.read(upToCount: Int(min(remaining, 64 * 1024 - 1) + 1)), !piece.isEmpty {
                    guard UInt64(piece.count) <= remaining else { status = 3; return }
                    try output.write(contentsOf: piece)
                    remaining -= UInt64(piece.count)
                }
                try output.close()
                status = 1
            } catch {
                status = 2
            }
        }
        return coordinationError == nil ? status : 2
    }
}

@_cdecl("polaris_ios_present_document")
func polarisIOSPresentDocument(_ attachment: UInt64, _ rawOperation: UInt8, _ rawPath: UnsafePointer<CChar>,
                               _ byteLimit: UInt64, _ context: UInt, _ reply: @escaping PolarisDocumentReply) {
    guard let path = String(validatingUTF8: rawPath) else { reply(context, 2, nil); return }
    DispatchQueue.main.async {
        guard let operation = PolarisDocumentOperation(rawValue: rawOperation),
              let owner = PolarisSceneDelegate.activeContent else {
            reply(context, 4, nil)
            return
        }
        owner.presentPolarisDocument(attachment: attachment, operation: operation, path: path,
                                     byteLimit: byteLimit, context: context, reply: reply)
    }
}
