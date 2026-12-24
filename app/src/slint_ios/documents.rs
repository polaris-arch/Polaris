//! Documents selected through the one foreground UIKit scene.
use std::{
    ffi::{c_char, CStr, CString},
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
    sync::Arc,
};
use tempfile::TempDir;
use tokio::sync::oneshot;

pub(crate) enum DocumentKind {
    Backup,
    Subscription,
}

impl DocumentKind {
    fn request(&self) -> (u8, u64) {
        match self {
            Self::Backup => (1, 16 * 1024 * 1024),
            Self::Subscription => (2, 10 * 1024 * 1024),
        }
    }
}

/// The imported copy and its directory live as long as the preview or caller.
pub(crate) struct ImportedDocument {
    path: PathBuf,
    name: String,
    _directory: Arc<TempDir>,
}

impl ImportedDocument {
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn name(&self) -> &str {
        &self.name
    }
}

pub(crate) async fn pick_document(
    attachment: u64,
    kind: DocumentKind,
) -> Result<Option<ImportedDocument>, String> {
    let directory = Arc::new(
        tempfile::Builder::new()
            .prefix("polaris-document-")
            .tempdir()
            .map_err(|_| "iOS document staging is unavailable")?,
    );
    let path = directory.path().join("selected");
    let (operation, max_bytes) = kind.request();
    let name = present(
        attachment,
        operation,
        &path,
        max_bytes,
        Some(Arc::clone(&directory)),
    )
    .await?;
    match name {
        DocumentReceipt::Imported(name) => Ok(Some(ImportedDocument {
            path,
            name,
            _directory: directory,
        })),
        DocumentReceipt::Exported => Err("iOS document receipt omitted the selected name".into()),
        DocumentReceipt::Canceled => Ok(None),
    }
}

/// A Taildrop selection uses the same UIKit picker and coordinator, with an
/// indexed destination per file so two providers can return the same name.
pub(crate) async fn pick_taildrop_documents(
    attachment: u64,
    limit: usize,
) -> Result<Vec<ImportedDocument>, String> {
    let directory = Arc::new(
        tempfile::Builder::new()
            .prefix("polaris-taildrop-incoming-")
            .tempdir()
            .map_err(|_| "iOS document staging is unavailable")?,
    );
    let names = match present(
        attachment,
        5,
        directory.path(),
        limit as u64,
        Some(Arc::clone(&directory)),
    )
    .await?
    {
        DocumentReceipt::Imported(names) => names,
        DocumentReceipt::Canceled => return Ok(Vec::new()),
        DocumentReceipt::Exported => {
            return Err("iOS document receipt omitted selected files".into())
        }
    };
    let names = serde_json::from_str::<Vec<String>>(&names)
        .map_err(|_| "Invalid iOS Taildrop selection receipt")?;
    if names.len() > limit {
        return Err("TAILDROP_TOO_MANY_FILES".into());
    }
    Ok(names
        .into_iter()
        .enumerate()
        .map(|(index, name)| ImportedDocument {
            path: directory.path().join(index.to_string()),
            name,
            _directory: Arc::clone(&directory),
        })
        .collect())
}

/// The file is fully written in the App sandbox before UIKit offers it to Files.
pub(crate) async fn export_document(attachment: u64, path: &Path) -> Result<bool, String> {
    if !path.is_absolute() {
        return Err("iOS document export needs an absolute staging path".into());
    }
    match present(attachment, 4, path, 0, None).await? {
        DocumentReceipt::Exported => Ok(true),
        DocumentReceipt::Canceled => Ok(false),
        DocumentReceipt::Imported(_) => Err("Invalid iOS document export receipt".into()),
    }
}

enum DocumentReceipt {
    Canceled,
    Exported,
    Imported(String),
}

type NativeResult = Result<DocumentReceipt, &'static str>;
type NativeCompletion = extern "C" fn(usize, u8, *const c_char);

extern "C" {
    fn polaris_ios_present_document(
        attachment: u64,
        operation: u8,
        path: *const c_char,
        max_bytes: u64,
        context: usize,
        completion: NativeCompletion,
    );
}

struct Reply {
    sender: oneshot::Sender<NativeResult>,
    _directory: Option<Arc<TempDir>>,
}

async fn present(
    attachment: u64,
    operation: u8,
    path: &Path,
    max_bytes: u64,
    directory: Option<Arc<TempDir>>,
) -> Result<DocumentReceipt, String> {
    let path = CString::new(path.as_os_str().as_bytes()).map_err(|_| "Invalid iOS staging path")?;
    let (sender, receiver) = oneshot::channel();
    let context = Box::into_raw(Box::new(Reply {
        sender,
        _directory: directory,
    })) as usize;
    // Swift copies this path before returning and owns exactly one completion.
    unsafe {
        polaris_ios_present_document(
            attachment,
            operation,
            path.as_ptr(),
            max_bytes,
            context,
            receive,
        )
    };
    receiver
        .await
        .map_err(|_| "iOS document picker did not complete")?
        .map_err(str::to_owned)
}

extern "C" fn receive(context: usize, status: u8, name: *const c_char) {
    let reply = unsafe { Box::from_raw(context as *mut Reply) };
    let result = match status {
        0 => Ok(DocumentReceipt::Canceled),
        1 if name.is_null() => Ok(DocumentReceipt::Exported),
        1 => unsafe { CStr::from_ptr(name) }
            .to_str()
            .ok()
            .filter(|name| !name.is_empty())
            .map(|name| DocumentReceipt::Imported(name.to_owned()))
            .ok_or("Invalid iOS document name"),
        2 => Err("iOS document transfer failed"),
        3 => Err("Selected document exceeds its size limit"),
        4 => Err("The foreground iOS scene cannot present a document"),
        5 => Err("TAILDROP_TOO_MANY_FILES"),
        _ => Err("Unrecognized iOS document response"),
    };
    let _ = reply.sender.send(result);
}
