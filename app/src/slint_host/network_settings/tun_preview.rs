use polaris_config_engine::builder::tun_exclusion_preview::{
    ExclusionReason, PreviewNote, TunExclusionPreview,
};
use polaris_slint_desktop_surface::NetworkSettingGroup;
use tokio::{runtime::Handle, sync::oneshot};

use crate::{runtime::AppRuntime, ui_read::UiReadDispatch};

use super::{group, words, Field, Kind, Lang, Owner, Row};

#[derive(Clone, Copy, PartialEq, Eq)]
struct Scope {
    saved: u64,
    generation: u64,
    network: Option<u64>,
    tailnet: u64,
}

impl Scope {
    fn read(runtime: &AppRuntime) -> Option<Self> {
        let proxy = runtime.proxy();
        Some(Self {
            saved: runtime.config().saved_revision(),
            generation: proxy.core_generation(),
            network: proxy.network_epoch(),
            tailnet: proxy.tun_exclusion_observation_key()?,
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Request {
    visit: u64,
    scope: Scope,
}

enum PreviewRead {
    Current(Option<TunExclusionPreview>),
    Superseded,
}

#[derive(Default)]
pub(super) struct View {
    visit: u64,
    requested: Option<Request>,
    pending: Option<(Request, oneshot::Receiver<PreviewRead>)>,
    report: Option<TunExclusionPreview>,
}

impl View {
    pub(super) fn invalidate(&mut self) {
        self.visit = self.visit.wrapping_add(1);
        self.requested = None;
        self.report = None;
    }

    pub(super) fn refresh(&mut self, owner: &Owner, executor: &Handle) -> bool {
        let current = Scope::read(owner).map(|scope| Request {
            visit: self.visit,
            scope,
        });
        let mut changed = false;
        if self.requested != current {
            changed = self.report.take().is_some();
            self.requested = None;
        }
        if let Some((request, pending)) = self.pending.as_mut() {
            let report = match pending.try_recv() {
                Ok(result) => result,
                Err(oneshot::error::TryRecvError::Empty) => return changed,
                Err(oneshot::error::TryRecvError::Closed) => PreviewRead::Current(None),
            };
            if Some(*request) == current && self.requested == current {
                match report {
                    PreviewRead::Current(report) => {
                        changed |= self.report != report;
                        self.report = report;
                    }
                    PreviewRead::Superseded => self.requested = None,
                }
            }
            self.pending = None;
        }
        if let Some(request) = current.filter(|current| Some(*current) != self.requested) {
            let owner = owner.clone();
            let (send, receive) = oneshot::channel();
            self.requested = Some(request);
            self.pending = Some((request, receive));
            drop(executor.spawn_blocking(move || {
                if Scope::read(&owner) != Some(request.scope) {
                    let _ = send.send(PreviewRead::Superseded);
                    return;
                }
                let report = UiReadDispatch::from_owner(&owner)
                    .tun_exclusion_preview()
                    .ok()
                    .filter(|preview| preview.observed_key == request.scope.tailnet)
                    .map(|preview| preview.report);
                let reads_current_scope = Scope::read(&owner) == Some(request.scope);
                let _ = send.send(if reads_current_scope {
                    PreviewRead::Current(report)
                } else {
                    PreviewRead::Superseded
                });
            }));
        }
        changed
    }

    pub(super) fn group(&self, lang: Lang) -> NetworkSettingGroup {
        project(lang, self.report.as_ref())
    }

    pub(super) fn explains_linux(&self) -> bool {
        self.report.as_ref().is_some_and(|report| {
            report.tun_active
                && report
                    .notes
                    .iter()
                    .any(|note| linux_ignored(note).is_some())
        })
    }
}

fn linux_ignored(note: &PreviewNote) -> Option<usize> {
    note.exclusion
        .as_ref()
        .filter(|detail| detail.reason == ExclusionReason::LinuxIgnoredInbound)
        .map(|detail| detail.count)
        .or(note.linux_ignored_inbound_count)
}

fn note_text(lang: Lang, note: &PreviewNote) -> String {
    let text = |key| words(lang, &["settings", "tun", key]);
    if let Some(count) = linux_ignored(note) {
        return format!(
            "{} {}",
            text("inboundLinuxNote"),
            text("inboundLinuxIgnoredCount").replace("{{n}}", &count.to_string())
        );
    }
    let Some(detail) = &note.exclusion else {
        return text("previewUnknownNotice").into();
    };
    let key = match detail.reason {
        ExclusionReason::LinuxIgnoredInbound => "inboundLinuxIgnoredCount",
        ExclusionReason::InboundLoopback => "previewInboundLoopback",
        ExclusionReason::InvalidInbound => "previewInvalidInbound",
        ExclusionReason::MeshOverlap => "previewMeshOverlap",
        ExclusionReason::MacLanOverlap => "previewMacLanOverlap",
        ExclusionReason::CustomRuleOverlap => "previewCustomRuleOverlap",
        ExclusionReason::InvalidLanBypass => "previewInvalidLanBypass",
        ExclusionReason::LanBypassLoopback => "previewLanBypassLoopback",
    };
    let cidrs = detail
        .cidrs
        .iter()
        .map(|cidr| format!("\u{2066}{cidr}\u{2069}"))
        .collect::<Vec<_>>()
        .join(", ");
    text(key)
        .replace("{{n}}", &detail.count.to_string())
        .replace("{{cidrs}}", &cidrs)
}

fn project(lang: Lang, report: Option<&TunExclusionPreview>) -> NetworkSettingGroup {
    let text = |key| words(lang, &["settings", "tun", key]);
    let status = match report {
        None => "effectiveExcludeUnavailable",
        Some(report) if !report.tun_active => "effectiveExcludeNotTun",
        Some(report) if report.effective.is_empty() => "effectiveExcludeEmpty",
        Some(_) => "",
    };
    let mut rows = vec![Row {
        kind: Kind::Summary,
        description: text("effectiveExcludeScope").into(),
        value: if status.is_empty() { "" } else { text(status) }.into(),
        ..Row::default()
    }];
    if let Some(report) = report {
        if report.tun_active {
            rows.extend(report.effective.iter().map(|cidr| Row {
                kind: Kind::ReadOnly,
                value: cidr.as_str().into(),
                ..Row::default()
            }));
        }
        rows.extend(report.notes.iter().map(|note| Row {
            kind: Kind::Summary,
            notice: note_text(lang, note).into(),
            notice_box: true,
            ..Row::default()
        }));
    }
    rows.push(Row {
        kind: Kind::Action,
        field: Field::RefreshTunPreview,
        value: words(lang, &["common", "refresh"]).into(),
        enabled: true,
        ..Row::default()
    });
    group(text("effectiveExcludeBlock"), rows)
}
