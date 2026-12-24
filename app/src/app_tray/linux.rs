//! GTK presentation of the shared tray menu model.

use std::rc::Rc;

use gtk::prelude::*;
use polaris_config_engine::user_config::dns_constants::{BLOCK_SERVER_ID, DIRECT_SERVER_ID};

use super::{MenuAction, TrayMenuGroupLabel, TrayMenuModel};
use crate::i18n::{key, t, Lang};
use crate::ui_read::desktop_core::{tray_proxy_action, TrayProxyAction};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Action {
    QuickControls,
    Menu(MenuAction),
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Entry {
    Item {
        label: String,
        action: Action,
        enabled: bool,
        checked: Option<bool>,
    },
    Group(String, Vec<Entry>),
    Separator,
}

pub(super) fn entries(model: &TrayMenuModel) -> Vec<Entry> {
    use Entry::{Group, Separator};
    use MenuAction::*;

    let lang = model.lang;
    let text = |key| t(lang, key);
    let item = |key, action, enabled| Entry::Item {
        label: text(key),
        action: Action::Menu(action),
        enabled,
        checked: None,
    };
    let check = |label, action, enabled, checked| Entry::Item {
        label,
        action: Action::Menu(action),
        enabled,
        checked: Some(checked),
    };

    let proxy_action = tray_proxy_action(model.running, model.starting);
    let selected = model.selected_server_id.as_deref();
    let has_real_nodes = !model.node_groups.is_empty();
    let startable = has_real_nodes || matches!(selected, Some(DIRECT_SERVER_ID | BLOCK_SERVER_ID));
    let toggle = item(
        match proxy_action {
            TrayProxyAction::Start => key::TRAY_CONNECT,
            TrayProxyAction::Stop => key::TRAY_DISCONNECT,
            TrayProxyAction::Cancel => key::TRAY_CANCEL_STARTUP,
        },
        ToggleProxy,
        proxy_action != TrayProxyAction::Start || startable,
    );

    let can_block = model.mode != "direct";
    let mut block_label = text(key::TRAY_BLOCKED);
    if !can_block {
        block_label.push_str(" · ");
        block_label.push_str(&text(key::TRAY_NO_EFFECT_IN_DIRECT));
    }
    let mut nodes = vec![
        check(
            text(key::TRAY_MODE_DIRECT),
            SelectExit(DIRECT_SERVER_ID.into()),
            true,
            selected == Some(DIRECT_SERVER_ID),
        ),
        check(
            block_label,
            SelectExit(BLOCK_SERVER_ID.into()),
            can_block,
            selected == Some(BLOCK_SERVER_ID),
        ),
    ];
    if has_real_nodes {
        nodes.push(Separator);
    }
    for group in &model.node_groups {
        let label = match &group.label {
            TrayMenuGroupLabel::Manual => text(key::TRAY_GROUP_MANUAL),
            TrayMenuGroupLabel::Mesh => text(key::TRAY_GROUP_MESH),
            TrayMenuGroupLabel::Subscription { name, .. } => name.clone(),
        };
        let mut children = Vec::new();
        if group.truncated() {
            children.push(item(key::TRAY_MANAGE_IN_MAIN, ManageNodes, true));
            children.push(Separator);
        }
        children.extend(group.nodes.iter().map(|node| {
            check(
                node.name.clone(),
                SelectExit(node.id.clone()),
                true,
                selected == Some(node.id.as_str()),
            )
        }));
        nodes.push(Group(label, children));
    }

    vec![
        Entry::Item {
            label: text(key::TRAY_QUICK_CONTROLS),
            action: Action::QuickControls,
            enabled: true,
            checked: None,
        },
        Separator,
        toggle,
        Separator,
        Group(text(key::TRAY_NODES), nodes),
        Group(
            text(key::TRAY_GROUP_MODE),
            crate::tray::ROUTING_MODES
                .into_iter()
                .map(|mode| {
                    check(
                        text(crate::tray::routing_key(mode)),
                        Routing(mode),
                        true,
                        mode == model.mode,
                    )
                })
                .collect(),
        ),
        Group(
            text(key::TRAY_GROUP_TAKEOVER),
            crate::tray::TAKEOVER_KINDS
                .into_iter()
                .map(|kind| {
                    check(
                        text(crate::tray::takeover_key(kind)),
                        Takeover(kind),
                        true,
                        kind == model.mode_type,
                    )
                })
                .collect(),
        ),
        item(
            if model.speed_testing {
                key::TRAY_STOP_SPEEDTEST
            } else {
                key::TRAY_SPEEDTEST
            },
            SpeedTest,
            model.speed_testing || (has_real_nodes && !model.starting),
        ),
        Separator,
        item(key::TRAY_OPEN_MAIN, Show, true),
        item(key::TRAY_OPEN_SETTINGS, OpenSettings, true),
        item(key::TRAY_CHECK_UPDATE, CheckUpdate, true),
        Separator,
        item(key::TRAY_LOCK_NOW, Lock, true),
        item(key::TRAY_LIGHTWEIGHT, EnterLightweight, true),
        Separator,
        item(key::TRAY_QUIT, Quit, true),
    ]
}

pub(crate) fn menu(model: &TrayMenuModel, dispatch: &Rc<dyn Fn(Action)>) -> gtk::Menu {
    fn render(
        entries: Vec<Entry>,
        dispatch: &Rc<dyn Fn(Action)>,
        direction: gtk::TextDirection,
    ) -> gtk::Menu {
        let menu = gtk::Menu::new();
        menu.set_direction(direction);
        for entry in entries {
            let item: gtk::MenuItem = match entry {
                Entry::Separator => gtk::SeparatorMenuItem::new().upcast(),
                Entry::Group(label, children) => {
                    let item = gtk::MenuItem::with_label(&label);
                    item.set_submenu(Some(&render(children, dispatch, direction)));
                    item
                }
                Entry::Item {
                    label,
                    action,
                    enabled,
                    checked,
                } => {
                    let dispatch = Rc::clone(dispatch);
                    if let Some(checked) = checked {
                        let item = gtk::CheckMenuItem::with_label(&label);
                        item.set_active(checked);
                        item.connect_toggled(move |item| {
                            if item.is_active() != checked {
                                // GTK toggles before dispatch. Restore the last applied
                                // readback; the nested toggled signal matches `checked`.
                                item.set_active(checked);
                                if item.is_sensitive() {
                                    dispatch(action.clone());
                                }
                            }
                        });
                        item.set_sensitive(enabled);
                        item.upcast()
                    } else {
                        let item = gtk::MenuItem::with_label(&label);
                        item.connect_activate(move |item| {
                            if item.is_sensitive() {
                                dispatch(action.clone());
                            }
                        });
                        item.set_sensitive(enabled);
                        item
                    }
                }
            };
            item.set_direction(direction);
            menu.append(&item);
            item.show();
        }
        menu
    }

    let direction = if model.lang == Lang::Fa {
        gtk::TextDirection::Rtl
    } else {
        gtk::TextDirection::Ltr
    };
    render(entries(model), dispatch, direction)
}
