//! Existing application icon fields and cache-backed display.

use super::*;

const EMOJI: [&str; 8] = ["🌐", "📺", "🎬", "🎮", "💬", "🤖", "🛒", "🎵"];
const DEFAULT_EMOJI: &str = EMOJI[0];

pub(super) fn append_fields(
    fields: &mut Vec<RoutingEntityField>,
    initial: &Value,
    labels: &Value,
    custom_visibility: Option<i32>,
) {
    let method_index = fields.len() as i32;
    let existing = text(&initial["iconUrl"]);
    let emoji = text(&initial["emoji"]);
    let remote = crate::icon_cache::is_http_url(existing);
    let mut methods = Choices::default();
    methods.push("letter", text(&labels["icoLetter"]));
    methods.push("online", text(&labels["icoOnline"]));
    methods.push("url", "URL");
    methods.push("emoji", "Emoji");
    if !existing.is_empty() && !remote {
        methods.push("keep", text(&labels["icon"]));
    }
    let selected = if remote {
        2
    } else if !existing.is_empty() {
        4
    } else if !emoji.is_empty() {
        3
    } else {
        0
    };
    let mut method = choice("iconMethod", text(&labels["iconMethod"]), methods, selected);
    if let Some(which) = custom_visibility {
        method.visibility_field = 0;
        method.visibility_choice = which;
    }
    fields.push(method);

    let mut emojis = Choices::default();
    for emoji in EMOJI {
        emojis.push(emoji, emoji);
    }
    if !emoji.is_empty() && emojis.position(emoji).is_none() {
        emojis.push(emoji, emoji);
    }
    let selected = emojis.position(emoji).unwrap_or_default();
    let online = field("iconOnline", text(&labels["icoOnline"]), "");
    let url = field("iconUrl", "URL", if remote { existing } else { "" });
    let emoji = choice("iconEmoji", "Emoji", emojis, selected);
    for (index, mut field) in [online, url, emoji].into_iter().enumerate() {
        field.visibility_field = method_index;
        field.visibility_choice = index as i32 + 1;
        fields.push(field);
    }
}

pub(super) fn apply(preset: &mut Value, fields: &FieldValues<'_>) -> Result<(), &'static str> {
    let raw = preset.as_object_mut().ok_or(INVALID)?;
    match fields.get("iconMethod") {
        "" | "keep" => {}
        "letter" => {
            raw.remove("iconUrl");
            raw.insert("emoji".into(), "".into());
        }
        "emoji" => {
            raw.remove("iconUrl");
            let emoji = fields.get("iconEmoji");
            raw.insert(
                "emoji".into(),
                if emoji.is_empty() {
                    DEFAULT_EMOJI
                } else {
                    emoji
                }
                .into(),
            );
        }
        "url" | "online" => {
            if let Some(source) = source(fields)? {
                raw.insert("iconUrl".into(), source.into());
            } else {
                raw.remove("iconUrl");
            }
            raw.insert("emoji".into(), "".into());
        }
        _ => return Err(INVALID),
    }
    Ok(())
}

pub(super) fn source<'a>(fields: &FieldValues<'a>) -> Result<Option<&'a str>, &'static str> {
    let name = match fields.get("iconMethod") {
        "online" => "iconOnline",
        "url" => "iconUrl",
        _ => return Err(INVALID),
    };
    let source = fields.get(name).trim();
    if source.is_empty() {
        return Ok(None);
    }
    crate::icon_cache::is_http_url(source)
        .then_some(Some(source))
        .ok_or("APP_ICON_URL_INVALID")
}

/// Promote an explicitly saved URL to the formal per-app cache. The URL stays
/// authoritative on fetch/write failure, and a replaced or removed app wins
/// over an in-flight promotion.
pub(super) async fn promote(owner: &AppRuntime, app_id: &str, source: &str) {
    let config = owner.config();
    if config.has_staged_pending()
        || !config.published_config().is_some_and(|(value, _)| {
            find(&value, "customAppPresets", "id", app_id)
                .is_some_and(|preset| preset["iconUrl"] == source)
        })
    {
        return;
    }
    let Ok((extension, bytes)) = crate::icon_cache::selected_icon_bytes(owner, source).await else {
        return;
    };
    let reference = crate::icon_cache::selected_icon_reference(app_id, extension);
    let prepared = config.prepare_config_edit(|candidate| {
        let Some(preset) = candidate["customAppPresets"]
            .as_array_mut()
            .and_then(|presets| presets.iter_mut().find(|preset| preset["id"] == app_id))
        else {
            return Decision::Skip(());
        };
        if preset["iconUrl"] != source {
            return Decision::Skip(());
        }
        preset["iconUrl"] = reference.as_str().into();
        Decision::Write(())
    });
    let Ok(((), Some(edit))) = prepared else {
        return;
    };
    let path = crate::icon_cache::icons_dir(config.dir());
    let result = config.commit_prepared_config_edit(
        &edit,
        || {
            !config.has_staged_pending()
                && crate::icon_cache::write_icon(&path, app_id, extension, &bytes)
                    .is_ok_and(|written| written == reference)
        },
        |_| {},
    );
    if let Err(error) = result {
        log::debug!("could not publish selected application icon: {error}");
    }
}

pub(super) fn show_saved(ui: &Dashboard, owner: &AppRuntime, source: &str) {
    ui.set_routing_app_icon_source(source.into());
    ui.set_routing_app_icon(read(owner, source));
}

pub(in crate::slint_host::routing) fn read(owner: &AppRuntime, source: &str) -> slint::Image {
    crate::icon_cache::cached_icon_bytes(owner.config().dir(), source)
        .and_then(|bytes| slint::Image::load_from_data(&bytes, None).ok())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icon_method_preserves_the_old_reference_or_writes_the_selected_kind() {
        let original = json!({"iconUrl": "polaris-icon://c/app.png", "emoji": ""});
        let mut preset = original.clone();
        apply(
            &mut preset,
            &FieldValues(&[("iconMethod".into(), "keep".into())]),
        )
        .unwrap();
        assert_eq!(preset, original);

        let incorrect_url = [
            ("iconMethod".into(), "url".into()),
            ("iconUrl".into(), "file:///private/app.png".into()),
        ];
        assert_eq!(
            apply(&mut preset, &FieldValues(&incorrect_url)),
            Err("APP_ICON_URL_INVALID")
        );
        assert_eq!(preset, original);

        let url = [
            ("iconMethod".into(), "online".into()),
            ("iconOnline".into(), "https://example.com/app.png".into()),
        ];
        apply(&mut preset, &FieldValues(&url)).unwrap();
        assert_eq!(preset["iconUrl"], "https://example.com/app.png");

        let manual = [
            ("iconMethod".into(), "url".into()),
            ("iconUrl".into(), " https://example.com/custom.png ".into()),
        ];
        apply(&mut preset, &FieldValues(&manual)).unwrap();
        assert_eq!(preset["iconUrl"], "https://example.com/custom.png");

        let emoji = [
            ("iconMethod".into(), "emoji".into()),
            ("iconEmoji".into(), "🎮".into()),
        ];
        apply(&mut preset, &FieldValues(&emoji)).unwrap();
        assert!(preset.get("iconUrl").is_none());
        assert_eq!(preset["emoji"], "🎮");

        for method in ["letter", "online", "url"] {
            let mut preset = json!({"iconUrl": "https://example.com/app.png", "emoji": "🎮"});
            apply(
                &mut preset,
                &FieldValues(&[("iconMethod".into(), method.into())]),
            )
            .unwrap();
            assert!(preset.get("iconUrl").is_none());
            assert_eq!(preset["emoji"], "");
        }
    }
}
