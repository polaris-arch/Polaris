//! Acknowledge damaged built-ins through the same confirmed resource repair.

use polaris_slint_desktop_surface::{
    ApplicationPage, BuiltinRepairPromptData, Dashboard, RoutingSection,
};
use slint::ComponentHandle;
use tokio::{
    runtime::Handle,
    sync::oneshot::{self, error::TryRecvError},
};

use crate::{
    i18n::{runtime_lang, Lang},
    runtime::proxy::ProxyStatus,
    slint_host::{view::Owner, words},
};

#[derive(Clone, PartialEq, Eq)]
struct Target {
    generation: u64,
    tags: Vec<String>,
}

impl Target {
    fn current(status: &ProxyStatus) -> Option<Self> {
        (!status.starting && !status.lifecycle_busy && !status.builtin_rule_tags.is_empty()).then(
            || Self {
                generation: status.main_generation,
                tags: status.builtin_rule_tags.clone(),
            },
        )
    }
}

type RepairResult = Result<bool, &'static str>;
type Delivery = (RepairResult, Option<super::ResourceReceipt>);

#[derive(Default)]
pub(in crate::slint_host) struct RepairNotice {
    offer: Option<Target>,
    dismissed: Option<Vec<String>>,
    pending: Option<oneshot::Receiver<Delivery>>,
}

impl RepairNotice {
    pub(in crate::slint_host) fn rearm(&mut self) {
        self.dismissed = None;
    }

    pub(in crate::slint_host) fn dismiss(&mut self, ui: &Dashboard) {
        if self.pending.is_none() {
            self.dismissed = self.offer.take().map(|offer| offer.tags);
            ui.set_builtin_repair_prompt(Default::default());
        }
    }

    pub(in crate::slint_host) fn refresh(
        &mut self,
        ui: &Dashboard,
        owner: &Owner,
        status: &ProxyStatus,
        visible: bool,
        lang: Lang,
    ) {
        if let Some(pending) = self.pending.as_mut() {
            let outcome = match pending.try_recv() {
                Ok(outcome) => Some(outcome),
                Err(TryRecvError::Closed) => Some((Err("RULE_RESOURCE_REPAIR_FAILED"), None)),
                Err(TryRecvError::Empty) => None,
            };
            if let Some((outcome, receipt)) = outcome {
                self.pending = None;
                if visible {
                    if let Some(receipt) = receipt {
                        if showing_resources(ui) {
                            super::publish_resources(ui, owner, receipt);
                        }
                    }
                    let message = match outcome {
                        Ok(true) => words(lang, "resources", "resetBuiltinDone"),
                        Ok(false) => "",
                        Err(code) => super::super::view::edit_feedback(lang, Err(code)),
                    };
                    ui.set_action_feedback(message.into());
                }
            }
        }
        if status.builtin_rule_tags.is_empty() {
            self.dismissed = None;
        }
        let open = visible
            && !ui.get_pending_model().open
            && !ui.get_routing_entity_draft().open
            && !ui.get_routing_rule_draft().open
            && ui.get_routing_picker().ticket.is_empty();
        let busy = self.pending.is_some();
        self.offer = if open && !busy {
            Target::current(status).filter(|target| self.dismissed.as_ref() != Some(&target.tags))
        } else {
            None
        };
        let next = if open && (self.offer.is_some() || busy) {
            BuiltinRepairPromptData {
                open: true,
                busy,
                title: words(lang, "resources", "repairBuiltinTitle").into(),
                body: words(lang, "resources", "repairBuiltinMessage").into(),
                confirm_label: if busy {
                    words(lang, "common", "loading")
                } else {
                    words(lang, "resources", "repairBuiltinAction")
                }
                .into(),
                dismiss_label: words(lang, "common", "cancel").into(),
            }
        } else {
            BuiltinRepairPromptData::default()
        };
        if ui.get_builtin_repair_prompt() != next {
            ui.set_builtin_repair_prompt(next);
        }
    }

    pub(in crate::slint_host) fn confirm(
        &mut self,
        ui: &Dashboard,
        owner: &Owner,
        executor: &Handle,
    ) {
        if ui.get_privacy_covered()
            || !ui.window().is_visible()
            || ui.window().is_minimized()
            || self.pending.is_some()
        {
            return;
        }
        let Some(target) = self.offer.take() else {
            return;
        };
        let status = owner.proxy().status();
        if Target::current(&status).as_ref() != Some(&target) {
            self.refresh(ui, owner, &status, true, runtime_lang(Some(owner)));
            return;
        }
        let (send, receive) = oneshot::channel();
        self.pending = Some(receive);
        self.refresh(ui, owner, &status, true, runtime_lang(Some(owner)));
        let readback = showing_resources(ui);
        let owner = owner.clone();
        executor.spawn(async move {
            let result =
                super::entity::resource::repair_damaged(&owner, target.generation, &target.tags)
                    .await;
            let receipt = if readback {
                tokio::task::spawn_blocking(move || super::read_resources(&owner))
                    .await
                    .ok()
                    .flatten()
            } else {
                None
            };
            let _ = send.send((result, receipt));
        });
    }
}

fn showing_resources(ui: &Dashboard) -> bool {
    ui.get_page() == ApplicationPage::Routing
        && ui.get_routing_section() == RoutingSection::Resources
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repair_offers_require_a_settled_core_and_the_exact_damage() {
        let mut status = ProxyStatus::default();
        assert!(Target::current(&status).is_none());
        status.main_generation = 8;
        status.builtin_rule_tags = vec!["geoip-cn".into()];
        let displayed = Target::current(&status).unwrap();
        status.lifecycle_busy = true;
        assert!(Target::current(&status).is_none());
        status.lifecycle_busy = false;
        status.main_generation += 1;
        assert!(Target::current(&status).as_ref() != Some(&displayed));
        status.main_generation = displayed.generation;
        status.builtin_rule_tags.push("geosite-cn".into());
        assert!(Target::current(&status).as_ref() != Some(&displayed));
    }
}
