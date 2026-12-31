use super::*;
use crate::runtime::proxy::runtime_config::HotConfigEditOutcome::Saved;
use crate::test_support::TestDir;

fn identity(runtime: &AppRuntime, id: &str) -> RoutingEntityIdentity {
    let (config, revision) = runtime.config().published_config().unwrap();
    RoutingEntityIdentity {
        kind: RoutingEntityKind::Application,
        id: id.into(),
        saved_revision: revision,
        saved_version: config_version(&config),
        row_stage_revision: None,
        from_row: false,
    }
}

fn custom_app(runtime: &AppRuntime, name: &str) -> RoutingEntityEdit {
    RoutingEntityEdit {
        identity: identity(runtime, ""),
        fields: [
            ("preset", "custom"),
            ("name", name),
            ("action", "direct"),
            ("enabled", "true"),
            ("processNames", "toplevel-app"),
            ("iconMethod", "letter"),
        ]
        .map(|(field, value)| (field.into(), value.into()))
        .to_vec(),
    }
}

#[test]
fn new_application_uses_the_same_saved_categories_as_the_catalog() {
    use slint::Model;
    let mut config =
        json!({"appCategories":{"order":["team","video"],"names":{"team":"Work","video":"TV"}}});
    let form = app_draft(&config, &config, "", Lang::EnUS).unwrap();
    let category = form
        .fields
        .iter()
        .find(|item| item.id == "category")
        .unwrap();
    assert_eq!(category.choices.labels.row_data(0).unwrap(), "Work");
    assert_eq!(category.choices.labels.row_data(1).unwrap(), "TV");
    assert_eq!(
        category
            .choices
            .ids
            .row_data(category.selected as usize)
            .unwrap(),
        "video"
    );
    let fields = [
        ("preset", "custom"),
        ("name", "Editor"),
        ("processNames", "editor"),
        ("action", "direct"),
        ("enabled", "true"),
        ("category", "team"),
        ("iconMethod", "letter"),
    ]
    .map(|(k, v)| (k.to_owned(), v.to_owned()));
    apply_application(
        &mut config,
        Platform::Linux,
        "",
        Some(FieldValues(&fields)),
        Some("custom-editor"),
        None,
    )
    .unwrap();
    assert_eq!(config["customAppPresets"][0]["category"], "team");
    assert_eq!(config["appRules"][0]["action"], "direct");
}

#[test]
fn network_scene_draft_and_save_keep_each_wifi_name_literal() {
    use slint::Model;

    let names = [
        " Office ",
        "office",
        "Lab\r\nGuest",
        "01234567890123456789012345678901",
    ];
    let mut config = json!({ "networkProfiles": [{
        "id": "office",
        "name": "Old name",
        "enabled": true,
        "match": { "ssids": names }
    }] });
    let draft = network_draft(&config, "office", Lang::EnUS).unwrap();
    assert_eq!(draft.fields[1].id, "enabled");
    assert_eq!(draft.fields[2].id, "ssids");
    let wifi = &draft.fields[2].wifi_names;
    assert!(wifi
        .iter()
        .map(|name| name.to_string())
        .eq(names.map(str::to_owned)));

    let fields = [
        ("name".to_owned(), "New name".to_owned()),
        ("enabled".into(), "true".into()),
    ]
    .into_iter()
    .chain(wifi.iter().map(|name| ("ssids".into(), name.to_string())))
    .collect::<Vec<_>>();
    assert_eq!(
        apply_network(&mut config, "office", Some(FieldValues(&fields)), None),
        Ok(true)
    );
    assert_eq!(config["networkProfiles"][0]["match"]["ssids"], json!(names));
}

#[test]
fn application_edits_require_a_local_condition_and_preserve_foreign_identities() {
    for (platform, local_field, local_value) in [
        (Platform::Ios, "geositeTags", "github"),
        (Platform::Android, "packageNames", "org.example.editor"),
        (Platform::Linux, "processNames", "editor"),
    ] {
        let mut saved = json!({
            "id": "custom-editor",
            "name": "Editor",
            "emoji": "",
            "geositeTags": ["old-tag"],
            "processNames": ["old-editor"],
            "packageNames": ["org.example.old"]
        });
        if local_field != "geositeTags" {
            saved[local_field] = json!([]);
        }
        let mut config = json!({ "customAppPresets": [saved.clone()] });
        let mut fields = [
            ("name", "Editor"),
            ("action", "keep"),
            ("enabled", "true"),
            ("geositeTags", ""),
            ("processNames", ""),
            ("packageNames", ""),
        ]
        .map(|(field, value)| (field.to_owned(), value.to_owned()));

        let write = |config: &mut Value, fields: &[(String, String)]| {
            apply_application(
                config,
                platform,
                "custom-editor",
                Some(FieldValues(fields)),
                None,
                None,
            )
        };
        assert_eq!(write(&mut config, &fields), Err("APP_CONDITIONS_REQUIRED"));
        assert_eq!(config["customAppPresets"][0], saved);

        fields
            .iter_mut()
            .find(|(key, _)| key == local_field)
            .unwrap()
            .1 = local_value.into();
        assert_eq!(write(&mut config, &fields), Ok(true));
        let preset = &config["customAppPresets"][0];
        assert_eq!(preset[local_field], json!([local_value]));
        for field in ["processNames", "packageNames"] {
            if field != local_field {
                assert_eq!(preset[field], saved[field], "{platform:?}, {field}");
            }
        }
    }
}

#[tokio::test]
async fn a_custom_preset_without_an_app_rule_can_be_edited_and_removed() {
    let dir = TestDir::new("routing-app-preset-only-");
    let runtime = AppRuntime::new(dir.to_path_buf()).unwrap();
    runtime.config().load_full().unwrap();
    let mut draft = custom_app(&runtime, "Preset only");
    draft
        .fields
        .iter_mut()
        .find(|(key, _)| key == "action")
        .unwrap()
        .1 = "keep".into();
    assert!(matches!(
        save_entity(&runtime, draft).await,
        Ok(WriteReceipt::Runtime(Some(Saved { .. })))
    ));
    let config = runtime.config().current().unwrap();
    let id = config["customAppPresets"][0]["id"].as_str().unwrap();
    assert!(find(&config, "appRules", "appId", id).is_none());
    let original_rules = config.get("appRules");
    let updated = RoutingEntityEdit {
        identity: identity(&runtime, id),
        fields: [("name", "Renamed"), ("action", "keep"), ("enabled", "true")]
            .map(|(field, value)| (field.into(), value.into()))
            .to_vec(),
    };
    assert!(matches!(
        save_entity(&runtime, updated).await,
        Ok(WriteReceipt::Runtime(Some(Saved { .. })))
    ));
    let config = runtime.config().current().unwrap();
    assert_eq!(
        find(&config, "customAppPresets", "id", id).unwrap()["name"],
        "Renamed"
    );
    assert!(find(&config, "appRules", "appId", id).is_none());
    let stage = crate::commands::config::read_runtime_staged_settings(&runtime)
        .unwrap()
        .revision;
    let mut row = identity(&runtime, id);
    row.row_stage_revision = Some(stage + 1);
    assert!(matches!(
        delete_entity(&runtime, row.clone()).await,
        Err(CONFLICT)
    ));
    assert!(find(
        &runtime.config().current().unwrap(),
        "customAppPresets",
        "id",
        id
    )
    .is_some());
    row.row_stage_revision = Some(stage);
    assert!(matches!(
        delete_entity(&runtime, row).await,
        Ok(WriteReceipt::Runtime(Some(Saved { .. })))
    ));
    let config = runtime.config().current().unwrap();
    assert!(find(&config, "customAppPresets", "id", id).is_none());
    assert_eq!(config.get("appRules"), original_rules);
}

#[tokio::test]
async fn explicit_row_policy_commits_only_the_application_rule() {
    let dir = TestDir::new("routing-app-row-policy-");
    let runtime = AppRuntime::new(dir.to_path_buf()).unwrap();
    runtime.config().load_full().unwrap();
    let mut draft = custom_app(&runtime, "Preset only");
    draft
        .fields
        .iter_mut()
        .find(|(key, _)| key == "action")
        .unwrap()
        .1 = "keep".into();
    assert!(matches!(
        save_entity(&runtime, draft).await,
        Ok(WriteReceipt::Runtime(Some(Saved { .. })))
    ));
    let prior = runtime.config().current().unwrap();
    let id = prior["customAppPresets"][0]["id"].as_str().unwrap();
    assert!(find(&prior, "appRules", "appId", id).is_none());

    let mut row = identity(&runtime, id);
    row.row_stage_revision = Some(
        crate::commands::config::read_runtime_staged_settings(&runtime)
            .unwrap()
            .revision,
    );
    let policy = RoutingEntityEdit {
        identity: row,
        fields: vec![
            ("policy".into(), "proxy".into()),
            ("enabled".into(), "true".into()),
        ],
    };
    assert!(matches!(
        save_entity(&runtime, policy).await,
        Ok(WriteReceipt::Runtime(Some(Saved { .. })))
    ));
    let updated = runtime.config().current().unwrap();
    assert_eq!(updated["customAppPresets"], prior["customAppPresets"]);
    assert_eq!(
        find(&updated, "appRules", "appId", id),
        Some(&json!({
            "appId": id, "action": "proxy", "enabled": true
        }))
    );
}

fn stage_app(runtime: &AppRuntime, draft: RoutingEntityEdit, new_id: Option<&str>) -> u64 {
    use crate::runtime::config::RoutingPlacement;

    let (_, prepared) =
        prepare_entity_edit(runtime, draft.identity, Some(draft.fields), new_id).unwrap();
    let stage = crate::commands::config::read_runtime_staged_settings(runtime)
        .unwrap()
        .revision;
    runtime
        .config()
        .accept_routing_settings_edit(
            &prepared.unwrap(),
            Some(stage),
            StagedRoutingScope::Application,
            RoutingPlacement::Prepared,
            |_, _, _| true,
            || true,
        )
        .unwrap()
        .revision
}

fn app_policy(runtime: &AppRuntime, id: &str, action: &str) -> RoutingEntityEdit {
    let mut row = identity(runtime, id);
    row.from_row = true;
    row.row_stage_revision = Some(
        crate::commands::config::read_runtime_staged_settings(runtime)
            .unwrap()
            .revision,
    );
    RoutingEntityEdit {
        identity: row,
        fields: vec![
            ("policy".into(), action.into()),
            ("enabled".into(), "true".into()),
        ],
    }
}

#[tokio::test]
async fn choosing_the_saved_application_policy_reverts_only_that_pending_policy() {
    let dir = TestDir::new("routing-app-policy-revert-");
    let runtime = AppRuntime::new(dir.to_path_buf()).unwrap();
    runtime.config().load_full().unwrap();
    save_entity(&runtime, custom_app(&runtime, "Saved"))
        .await
        .unwrap();
    let saved = runtime.config().current().unwrap();
    let id = saved["customAppPresets"][0]["id"].as_str().unwrap();
    stage_app(&runtime, app_policy(&runtime, id, "block"), None);
    stage_app(
        &runtime,
        custom_app(&runtime, "Another draft"),
        Some("custom-other"),
    );

    assert!(matches!(
        save_entity(&runtime, app_policy(&runtime, id, "direct")).await,
        Ok(WriteReceipt::Reverted)
    ));
    assert_eq!(runtime.config().current().unwrap(), saved);
    let mut effective = saved.clone();
    overlay_runtime_staged_settings(&runtime, &mut effective).unwrap();
    assert_eq!(
        find(&effective, "appRules", "appId", id).unwrap()["action"],
        "direct"
    );
    assert!(find(&effective, "customAppPresets", "id", "custom-other").is_some());
}

#[tokio::test]
async fn editing_a_pending_application_keeps_its_id_and_policy() {
    let dir = TestDir::new("routing-app-pending-edit-");
    let runtime = AppRuntime::new(dir.to_path_buf()).unwrap();
    runtime.config().load_full().unwrap();
    let saved = runtime.config().current().unwrap();
    let id = "custom-pending";
    let stage = stage_app(&runtime, custom_app(&runtime, "Pending"), Some(id));
    let mut form = identity(&runtime, id);
    form.row_stage_revision = Some(stage);
    assert!(matches!(
        save_entity(
            &runtime,
            RoutingEntityEdit {
                identity: form,
                fields: [
                    ("name", "Edited pending"),
                    ("processNames", "editor"),
                    ("action", "keep"),
                    ("enabled", "true"),
                ]
                .map(|(field, value)| (field.into(), value.into()))
                .to_vec(),
            },
        )
        .await,
        Ok(WriteReceipt::Staged)
    ));
    assert_eq!(runtime.config().current().unwrap(), saved);
    let mut effective = saved;
    let receipt = overlay_runtime_staged_settings(&runtime, &mut effective).unwrap();
    let updated = find(&effective, "customAppPresets", "id", id).unwrap();
    assert_eq!(updated["name"], "Edited pending");
    assert_eq!(updated["processNames"], json!(["editor"]));
    assert_eq!(
        find(&effective, "appRules", "appId", id).unwrap()["action"],
        "direct"
    );

    let mut row = identity(&runtime, id);
    row.row_stage_revision = Some(receipt.revision);
    row.from_row = true;
    assert!(matches!(
        delete_entity(&runtime, row).await,
        Ok(WriteReceipt::Reverted)
    ));
    let mut reverted = runtime.config().current().unwrap();
    overlay_runtime_staged_settings(&runtime, &mut reverted).unwrap();
    for (collection, key) in APPLICATION_ROWS {
        assert!(find(&reverted, collection, key, id).is_none());
    }
}

#[tokio::test]
async fn renaming_a_pending_preset_does_not_create_a_proxy_rule() {
    let dir = TestDir::new("routing-app-pending-preset-only-");
    let runtime = AppRuntime::new(dir.to_path_buf()).unwrap();
    runtime.config().load_full().unwrap();
    let id = "custom-pending";
    let mut draft = custom_app(&runtime, "Pending");
    draft
        .fields
        .iter_mut()
        .find(|(field, _)| field == "action")
        .unwrap()
        .1 = "keep".into();
    let mut form = identity(&runtime, id);
    form.row_stage_revision = Some(stage_app(&runtime, draft, Some(id)));

    assert!(matches!(
        save_entity(
            &runtime,
            RoutingEntityEdit {
                identity: form,
                fields: [("name", "Renamed"), ("action", "keep"), ("enabled", "true")]
                    .map(|(field, value)| (field.into(), value.into()))
                    .to_vec(),
            },
        )
        .await,
        Ok(WriteReceipt::Staged)
    ));
    let mut effective = runtime.config().current().unwrap();
    overlay_runtime_staged_settings(&runtime, &mut effective).unwrap();
    assert_eq!(
        find(&effective, "customAppPresets", "id", id).unwrap()["name"],
        "Renamed"
    );
    assert!(find(&effective, "appRules", "appId", id).is_none());
}

#[tokio::test]
async fn pending_builtin_policy_can_be_removed_from_its_form_only() {
    let dir = TestDir::new("routing-app-pending-builtin-delete-");
    let runtime = AppRuntime::new(dir.to_path_buf()).unwrap();
    runtime.config().load_full().unwrap();
    let id = all_presets_dto().into_iter().next().unwrap().id;
    let stage = stage_app(&runtime, app_policy(&runtime, &id, "direct"), None);
    let mut form = identity(&runtime, &id);
    form.row_stage_revision = Some(stage);
    let mut row = form.clone();
    row.from_row = true;
    assert!(matches!(delete_entity(&runtime, row).await, Err(INVALID)));
    assert!(matches!(
        delete_entity(&runtime, form).await,
        Ok(WriteReceipt::Reverted)
    ));
    let mut effective = runtime.config().current().unwrap();
    overlay_runtime_staged_settings(&runtime, &mut effective).unwrap();
    assert!(find(&effective, "appRules", "appId", &id).is_none());
    assert!(is_builtin_app(&id));
}

#[test]
fn pending_application_uses_the_saved_output_catalog() {
    let id = all_presets_dto().into_iter().next().unwrap().id;
    let saved = json!({
        "autoSelectEnabled": true,
        "servers": [{"id":"exit", "name":"Exit", "protocol":"shadowsocks"}]
    });
    let mut effective = json!({
        "autoSelectEnabled": true,
        "servers": [{"id":"pending", "name":"Pending", "protocol":"tailscale"}]
    });
    let mut fields = [("policy", "node:pending"), ("enabled", "true")]
        .map(|(field, value)| (field.into(), value.into()));
    assert_eq!(
        apply_application(
            &mut effective,
            Platform::Linux,
            &id,
            Some(FieldValues(&fields)),
            None,
            Some(&saved)
        ),
        Err(INVALID)
    );
    for choice in ["node:exit", "auto:manual"] {
        fields[0].1 = choice.into();
        assert_eq!(
            apply_application(
                &mut effective,
                Platform::Linux,
                &id,
                Some(FieldValues(&fields)),
                None,
                Some(&saved)
            ),
            Ok(true),
        );
    }
    assert_eq!(
        find(&effective, "appRules", "appId", &id).unwrap()["targetAutoSelect"],
        json!({"scope": "manual"})
    );
}

#[tokio::test]
async fn an_older_application_form_cannot_overwrite_a_concurrent_addition() {
    let dir = TestDir::new("routing-app-edit-");
    let runtime = AppRuntime::new(dir.to_path_buf()).unwrap();
    runtime.config().load_full().unwrap();

    let first = custom_app(&runtime, "First");
    let stale = custom_app(&runtime, "Second");
    assert!(matches!(
        save_entity(&runtime, first).await,
        Ok(WriteReceipt::Runtime(Some(Saved { .. })))
    ));
    assert!(matches!(save_entity(&runtime, stale).await, Err(CONFLICT)));
    let reopened = custom_app(&runtime, "Second");
    assert!(matches!(
        save_entity(&runtime, reopened).await,
        Ok(WriteReceipt::Runtime(Some(Saved { .. })))
    ));

    let disk = crate::runtime::config::ConfigManager::new(dir.to_path_buf());
    let saved = disk.load_full().unwrap();
    assert_eq!(saved["customAppPresets"].as_array().unwrap().len(), 2);
    assert_eq!(saved["appRules"].as_array().unwrap().len(), 2);
    for name in ["First", "Second"] {
        let preset = saved["customAppPresets"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["name"] == name)
            .unwrap();
        let id = preset["id"].as_str().unwrap();
        assert_eq!(
            find(&saved, "appRules", "appId", id).unwrap()["action"],
            "direct"
        );
    }
}

#[tokio::test]
async fn deleting_an_application_cleans_its_icon_only_after_the_rule_and_preset_commit() {
    let dir = TestDir::new("routing-app-delete-");
    let runtime = AppRuntime::new(dir.to_path_buf()).unwrap();
    runtime.config().load_full().unwrap();
    assert!(matches!(
        save_entity(&runtime, custom_app(&runtime, "Custom")).await,
        Ok(WriteReceipt::Runtime(Some(Saved { .. })))
    ));
    let saved = runtime.config().current().unwrap();
    let id = saved["customAppPresets"][0]["id"].as_str().unwrap();
    let icons = crate::icon_cache::icons_dir(dir.path());
    crate::icon_cache::write_icon(&icons, id, "png", b"local test icon").unwrap();
    let icon = icons.join(format!("{id}.png"));

    runtime.config().fail_next_config_persist_for_test();
    assert!(delete_entity(&runtime, identity(&runtime, id))
        .await
        .is_err());
    let disk = crate::runtime::config::ConfigManager::new(dir.to_path_buf());
    let unchanged = disk.load_full().unwrap();
    assert!(find(&unchanged, "customAppPresets", "id", id).is_some());
    assert!(find(&unchanged, "appRules", "appId", id).is_some());
    assert!(icon.is_file());

    assert!(matches!(
        delete_entity(&runtime, identity(&runtime, id)).await,
        Ok(WriteReceipt::Runtime(Some(Saved { .. })))
    ));
    let disk = crate::runtime::config::ConfigManager::new(dir.to_path_buf());
    let removed = disk.load_full().unwrap();
    assert!(find(&removed, "customAppPresets", "id", id).is_none());
    assert!(find(&removed, "appRules", "appId", id).is_none());
    assert!(!icon.exists());
}
