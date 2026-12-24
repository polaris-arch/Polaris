//! Explicit gallery browsing, selection and preview with the existing caches.

use std::{
    cell::RefCell,
    collections::HashSet,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
};

use futures::{stream, StreamExt};
use slint::{ComponentHandle, Image, Model, ModelRc, VecModel};
use tokio::{sync::Mutex, task::JoinHandle};

use super::{
    current, load, runtime_lang, words, Dashboard, Entry, Handle, Owner, RoutingPickerAction,
    RoutingPickerData, RoutingPickerIntent, RoutingSection, ENTITY_CHANGED, INVALID,
};
use crate::{commands::rules::icons::load_icon_galleries, slint_host::view::runtime};

const ICONS: &str = "iconOnline";
const URL: &str = "iconUrl";
const MAX_VISIBLE_ICONS: usize = 16;

#[derive(Default)]
pub(crate) struct IconThumbnails {
    job: RefCell<Option<JoinHandle<()>>>,
    generation: Arc<AtomicU64>,
    // A refresh must clear the browse cache after old reads stop writing to it.
    cache_use: Arc<Mutex<()>>,
}

impl Drop for IconThumbnails {
    fn drop(&mut self) {
        self.cancel();
    }
}

impl IconThumbnails {
    pub(super) fn cancel(&self) {
        self.generation.fetch_add(1, Ordering::Relaxed);
        if let Some(job) = self.job.borrow_mut().take() {
            job.abort();
        }
    }

    pub(crate) fn show_window(
        &self,
        ui: &Dashboard,
        owner: &Owner,
        executor: &Handle,
        ticket: &str,
        first: i32,
        end: i32,
    ) {
        if ticket.is_empty() {
            self.cancel();
            return;
        }
        let Some(mut picker) = current(ui, ticket).filter(|picker| gallery_is_open(ui, picker))
        else {
            return;
        };
        let Some((first, end)) = thumbnail_range(first, end, picker.visible_rows.row_count())
        else {
            return;
        };
        self.cancel();
        let generation = self.generation.clone();
        let expected = generation.load(Ordering::Relaxed);
        let (images, needed) = thumbnail_window(&picker, first, end);
        picker.thumbnail_first = first as i32;
        picker.thumbnail_images = ModelRc::new(VecModel::from(images));
        ui.set_routing_picker(picker);
        if needed.is_empty() {
            return;
        }
        let owner = owner.clone();
        let weak = ui.as_weak();
        let cache_use = self.cache_use.clone();
        let ticket = ticket.to_owned();
        let job = executor.spawn(async move {
            let _cache = cache_use.lock().await;
            let reads = stream::iter(needed.into_iter().map(|(slot, url)| {
                let owner = &owner;
                let generation = &generation;
                async move {
                    if generation.load(Ordering::Relaxed) != expected {
                        return None;
                    }
                    let bytes = crate::icon_cache::preview_icon_bytes(&runtime(owner), &url)
                        .await
                        .ok()?;
                    Some((slot, url, bytes))
                }
            }));
            let mut reads = reads.buffer_unordered(3);
            while let Some(read) = reads.next().await {
                let Some((slot, url, bytes)) = read else {
                    continue;
                };
                let ticket = ticket.clone();
                let generation = generation.clone();
                let _ = weak.upgrade_in_event_loop(move |ui| {
                    if generation.load(Ordering::Relaxed) == expected {
                        publish_thumbnail(&ui, &ticket, first, slot, &url, &bytes);
                    }
                });
            }
        });
        *self.job.borrow_mut() = Some(job);
    }
}

fn gallery_is_open(ui: &Dashboard, picker: &RoutingPickerData) -> bool {
    picker.thumbnail_gallery
        && owns(picker)
        && !picker.busy
        && !ui.get_routing_edit_busy()
        && !ui.get_pending_model().open
        && ui.window().is_visible()
        && !ui.window().is_minimized()
        && ui.get_routing_section() == RoutingSection::Applications
        && source_field(ui, ICONS).is_some()
}

fn thumbnail_range(first: i32, end: i32, count: usize) -> Option<(usize, usize)> {
    let first = usize::try_from(first).ok()?;
    let end = usize::try_from(end)
        .ok()?
        .min(count)
        .min(first + MAX_VISIBLE_ICONS);
    (first < end).then_some((first, end))
}

fn thumbnail_window(
    picker: &RoutingPickerData,
    first: usize,
    end: usize,
) -> (Vec<Image>, Vec<(usize, String)>) {
    let mut requests = Vec::new();
    let previous_start = usize::try_from(picker.thumbnail_first).unwrap_or_default();
    let images = (first..end)
        .map(|index| {
            let image = index
                .checked_sub(previous_start)
                .and_then(|previous| picker.thumbnail_images.row_data(previous))
                .unwrap_or_default();
            if image.size().width == 0 {
                if let Some(row) = picker
                    .visible_rows
                    .row_data(index)
                    .filter(|row| row.thumbnail && row.available)
                {
                    requests.push((index - first, row.id.to_string()));
                }
            }
            image
        })
        .collect();
    (images, requests)
}

fn publish_thumbnail(
    ui: &Dashboard,
    ticket: &str,
    first: usize,
    slot: usize,
    url: &str,
    bytes: &[u8],
) {
    let Some(picker) = current(ui, ticket).filter(|picker| gallery_is_open(ui, picker)) else {
        return;
    };
    if picker.thumbnail_first != first as i32
        || !picker
            .visible_rows
            .row_data(first + slot)
            .is_some_and(|row| row.thumbnail && row.id == url)
    {
        return;
    }
    let Ok(image) = Image::load_from_data(bytes, None) else {
        return;
    };
    picker.thumbnail_images.set_row_data(slot, image);
}

pub(super) fn owns(picker: &RoutingPickerData) -> bool {
    picker.target == ICONS
}

pub(super) fn handle(
    ui: &Dashboard,
    owner: &Owner,
    executor: &Handle,
    thumbnails: &IconThumbnails,
    mut picker: RoutingPickerData,
    intent: RoutingPickerIntent,
) -> Result<(), &'static str> {
    let lang = runtime_lang(Some(&runtime(owner)));
    if ui.get_routing_section() != RoutingSection::Applications || ui.get_routing_edit_busy() {
        return Ok(());
    }
    use RoutingPickerAction::*;
    match intent.action {
        OpenIcons if picker.ticket.is_empty() => {
            let selected = source_field(ui, ICONS).ok_or(ENTITY_CHANGED)?.1.text;
            picker = RoutingPickerData {
                ticket: super::super::entity::entity_id("", "picker").into(),
                target: ICONS.into(),
                title: words(lang, "appAdd", "icoOnline").into(),
                placeholder: words(lang, "appAdd", "icoSearchPh").into(),
                no_match: words(lang, "appAdd", "noMatchIcon").into(),
                close_label: words(lang, "common", "cancel").into(),
                commit_label: words(lang, "common", "done").into(),
                refresh_label: words(lang, "common", "refresh").into(),
                single_selection: true,
                thumbnail_gallery: true,
                ..Default::default()
            };
            gallery(
                ui,
                owner,
                executor,
                thumbnails,
                picker,
                selected.trim().to_owned(),
                false,
            );
        }
        Refresh if !picker.busy && owns(&picker) => {
            thumbnails.cancel();
            picker.ticket = super::super::entity::entity_id("", "picker").into();
            picker.thumbnail_images = ModelRc::default();
            let selected = picker
                .rows
                .iter()
                .find(|row| row.checked)
                .map_or_else(String::new, |row| row.id.to_string());
            gallery(ui, owner, executor, thumbnails, picker, selected, true);
        }
        Commit if !picker.busy && owns(&picker) => {
            thumbnails.cancel();
            let selected = picker
                .rows
                .iter()
                .find(|row| row.checked && row.available)
                .ok_or(INVALID)?;
            let (index, mut field) = source_field(ui, ICONS).ok_or(ENTITY_CHANGED)?;
            field.text = selected.id;
            ui.get_routing_entity_draft()
                .fields
                .set_row_data(index, field);
            ui.set_routing_picker(Default::default());
            preview(ui, owner, executor, thumbnails, ICONS)?;
        }
        PreviewIcon if picker.ticket.is_empty() => preview(ui, owner, executor, thumbnails, URL)?,
        Close if !picker.busy => {
            thumbnails.cancel();
            ui.set_routing_picker(Default::default());
        }
        _ => {}
    }
    Ok(())
}

fn gallery(
    ui: &Dashboard,
    owner: &Owner,
    executor: &Handle,
    thumbnails: &IconThumbnails,
    picker: RoutingPickerData,
    selected: String,
    refresh: bool,
) {
    let lang = runtime_lang(Some(&runtime(owner)));
    let owner = owner.clone();
    let cache_use = thumbnails.cache_use.clone();
    load(
        ui,
        executor,
        lang,
        picker,
        if selected.is_empty() {
            Vec::new()
        } else {
            vec![selected]
        },
        (
            words(lang, "appAdd", "galleryError"),
            words(lang, "appAdd", "galleryEmpty"),
        ),
        async move {
            let _cache = cache_use.lock().await;
            let items = load_icon_galleries(&runtime(&owner), refresh).await;
            let mut seen = HashSet::new();
            Ok(items
                .into_iter()
                .filter_map(|item| {
                    let url = item.url.trim();
                    (crate::icon_cache::is_http_url(url) && seen.insert(url.to_owned())).then(
                        || Entry {
                            id: url.to_owned(),
                            label: item.name,
                            thumbnail: true,
                            ..Default::default()
                        },
                    )
                })
                .collect())
        },
    );
}

fn source_field(
    ui: &Dashboard,
    target: &str,
) -> Option<(usize, polaris_slint_desktop_surface::RoutingEntityField)> {
    let draft = ui.get_routing_entity_draft();
    (draft.open && draft.kind == polaris_slint_desktop_surface::RoutingEntityKind::Application)
        .then_some(())?;
    let (index, field) = draft
        .fields
        .iter()
        .enumerate()
        .find(|(_, field)| field.id == target)?;
    let source = draft
        .fields
        .row_data(field.visibility_field.try_into().ok()?)?;
    let source_visible = source.visibility_field < 0
        || draft
            .fields
            .row_data(source.visibility_field as usize)
            .is_some_and(|controller| controller.selected == source.visibility_choice);
    (source_visible && source.selected == field.visibility_choice).then_some((index, field))
}

fn preview(
    ui: &Dashboard,
    owner: &Owner,
    executor: &Handle,
    thumbnails: &IconThumbnails,
    target: &'static str,
) -> Result<(), &'static str> {
    let request = source_field(ui, target).ok_or(ENTITY_CHANGED)?.1.text;
    let source = request.trim().to_owned();
    if !crate::icon_cache::is_http_url(&source) {
        return Err("APP_ICON_URL_INVALID");
    }
    let owner = owner.clone();
    let lang = runtime_lang(Some(&runtime(&owner)));
    let revision = ui.get_routing_entity_draft().saved_revision.to_string();
    let weak = ui.as_weak();
    let cache_use = thumbnails.cache_use.clone();
    executor.spawn(async move {
        let _cache = cache_use.lock().await;
        let bytes = crate::icon_cache::preview_icon_bytes(&runtime(&owner), &source)
            .await
            .ok();
        let _ = weak.upgrade_in_event_loop(move |ui| {
            if ui.get_privacy_covered()
                || ui.get_page() != polaris_slint_desktop_surface::ApplicationPage::Routing
                || ui.get_routing_section() != RoutingSection::Applications
                || ui.get_routing_entity_draft().saved_revision != revision
                || !source_field(&ui, target).is_some_and(|(_, field)| field.text.trim() == source)
            {
                return;
            }
            if let Some(image) = bytes
                .as_deref()
                .and_then(|bytes| slint::Image::load_from_data(bytes, None).ok())
            {
                ui.set_routing_app_icon_source(request);
                ui.set_routing_app_icon(image);
            } else {
                ui.set_action_feedback(words(lang, "appAdd", "galleryError").into());
            }
        });
    });
    Ok(())
}
