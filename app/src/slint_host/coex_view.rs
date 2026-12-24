//! Present the runtime's existing read-only facts. The observer owns acquisition
//! and admission, including the displayed report revision on manual refresh.
use crate::{
    i18n::{self, Lang},
    runtime::AppRuntime,
};
use polaris_slint_desktop_surface::{
    CoexReportAction, CoexReportModel, CoexReportSection, CoexReportTable, Dashboard,
};
use serde_json::Value;
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use std::{collections::BTreeMap, rc::Rc};

const PAGE_SIZE: usize = 20;
type Pages = [usize; 3];

#[derive(Default)]
pub(super) struct CoexView {
    state: Option<Value>,
    lang: Option<Lang>,
    sections: BTreeMap<usize, Pages>,
}

impl CoexView {
    pub(super) fn sync(&mut self, ui: &Dashboard, owner: &AppRuntime, changed: bool) {
        if !visible(ui) {
            if self.state.take().is_some() {
                self.sections.clear();
                ui.set_coex_report(CoexReportModel::default());
            }
            return;
        }
        let lang = i18n::runtime_lang(Some(owner));
        let updated = (self.state.is_none() || changed) && self.accept(owner.proxy().coex_state());
        if updated || self.lang != Some(lang) {
            self.render(ui, lang);
        }
    }

    fn accept(&mut self, state: Value) -> bool {
        if let Some(current) = &self.state {
            if revision(&state)
                .zip(revision(current))
                .is_some_and(|(next, current)| next <= current)
            {
                return false;
            }
            if report(&state).map(|report| &report["reportRevision"])
                != report(current).map(|report| &report["reportRevision"])
            {
                self.sections.clear();
            }
        }
        self.state = Some(state);
        true
    }

    pub(super) fn intent(
        &mut self,
        ui: &Dashboard,
        owner: &AppRuntime,
        action: CoexReportAction,
        section: i32,
        table: i32,
    ) {
        if !visible(ui) || self.state.is_none() {
            return;
        }
        match action {
            CoexReportAction::Refresh => {
                let Some(revision) = self.state.as_ref().and_then(revision) else {
                    return;
                };
                self.sections.clear();
                self.accept(owner.proxy().coex_refresh(revision));
            }
            CoexReportAction::Section => {
                let Ok(section) = usize::try_from(section) else {
                    return;
                };
                if self.sections.remove(&section).is_none() {
                    if self
                        .state
                        .as_ref()
                        .and_then(report)
                        .map(|r| &r["snapshot"]["schemaVersion"])
                        != Some(&Value::from(2))
                    {
                        self.sections.retain(|key, _| *key == 0);
                    }
                    self.sections.insert(section, Pages::default());
                }
            }
            CoexReportAction::Previous | CoexReportAction::Next => {
                let (Ok(section), Ok(table)) = (usize::try_from(section), usize::try_from(table))
                else {
                    return;
                };
                let Some(page) = self
                    .sections
                    .get_mut(&section)
                    .and_then(|pages| pages.get_mut(table))
                else {
                    return;
                };
                *page = if action == CoexReportAction::Previous {
                    page.saturating_sub(1)
                } else {
                    page.saturating_add(1)
                };
            }
        }
        self.render(ui, i18n::runtime_lang(Some(owner)));
    }

    fn render(&mut self, ui: &Dashboard, lang: Lang) {
        self.lang = Some(lang);
        if let Some(state) = &self.state {
            ui.set_coex_report(project(state, lang, &self.sections));
        }
    }
}

fn visible(ui: &Dashboard) -> bool {
    ui.get_coex_report_visible() && ui.window().is_visible() && !ui.window().is_minimized()
}

fn revision(state: &Value) -> Option<u64> {
    state["reportRevision"].as_str()?.parse().ok()
}

fn report(state: &Value) -> Option<&Value> {
    known(&state["report"])
}

fn known(fact: &Value) -> Option<&Value> {
    (fact["status"].as_str() == Some("known")).then(|| &fact["value"])
}

fn model<T: Clone + 'static>(rows: Vec<T>) -> ModelRc<T> {
    ModelRc::from(Rc::new(VecModel::from(rows)))
}

fn strings(rows: Vec<String>) -> ModelRc<SharedString> {
    model(rows.into_iter().map(Into::into).collect())
}

type Copy = dyn Fn(&str) -> &'static str;
type FactCopy<'a> = (&'a str, &'a Value);

fn scalar(value: &Value, t: &Copy) -> String {
    match value {
        Value::String(value) => value.clone(),
        Value::Number(value) => value.to_string(),
        Value::Bool(value) => t(if *value { "true" } else { "false" }).into(),
        _ => t("unknown").into(),
    }
}

fn fact(label: &str, value: &Value, t: &Copy, show: impl FnOnce(&Value) -> String) -> String {
    let text = match known(value) {
        Some(value) => show(value),
        None => match value["reason"].as_str() {
            Some(reason) => format!("{} · {reason}", t("unknown")),
            None => t("unknown").into(),
        },
    };
    format!("{}: {text}", t(label))
}

fn fields(values: &[FactCopy<'_>], t: &Copy) -> Vec<String> {
    values
        .iter()
        .map(|(label, value)| fact(label, value, t, |value| scalar(value, t)))
        .collect()
}

fn table(
    label: &str,
    value: &Value,
    page: usize,
    t: &Copy,
    show: impl Fn(&Value) -> String,
) -> CoexReportTable {
    let Some(rows) = known(value).and_then(Value::as_array) else {
        return CoexReportTable {
            title: t(label).into(),
            lines: strings(vec![fact(label, value, t, |value| scalar(value, t))]),
            ..Default::default()
        };
    };
    let total = format!("{}: {}", t("total"), rows.len());
    if rows.is_empty() {
        return CoexReportTable {
            title: t(label).into(),
            lines: strings(vec![total, t("observedEmpty").into()]),
            ..Default::default()
        };
    }
    let start = page.min((rows.len() - 1) / PAGE_SIZE) * PAGE_SIZE;
    let end = (start + PAGE_SIZE).min(rows.len());
    let mut lines = vec![format!(
        "{}: {}–{end} / {}",
        t("displayed"),
        start + 1,
        rows.len()
    )];
    lines.extend(rows[start..end].iter().map(show));
    CoexReportTable {
        title: t(label).into(),
        lines: strings(lines),
        previous: start > 0,
        next: end < rows.len(),
    }
}

fn section(
    title: &str,
    open: Option<&Pages>,
    build: impl FnOnce(&Pages) -> (Vec<String>, Vec<CoexReportTable>),
) -> CoexReportSection {
    let (facts, tables) = open.map(build).unwrap_or_default();
    CoexReportSection {
        title: title.into(),
        expanded: open.is_some(),
        facts: strings(facts),
        tables: model(tables),
    }
}

fn project(state: &Value, lang: Lang, opened: &BTreeMap<usize, Pages>) -> CoexReportModel {
    let copy = &super::locale_catalog(lang)["settings"]["coex"];
    let t = move |key: &str| copy[key].as_str().unwrap_or("");
    let freshness = state["freshness"].as_str().unwrap_or("unavailable");
    let pending = known(&state["pending"]).is_some();
    let busy = matches!(
        state["activity"].as_str(),
        Some("running" | "runningWithPending")
    );
    let mut status = t(freshness).to_owned();
    if busy || pending {
        status.push_str(&format!(" · {}", t("busy")));
    }
    if pending {
        status.push_str(&format!(" · {}", t("queued")));
    }
    let snapshot = report(state).map(|value| &value["snapshot"]);
    let windows = snapshot.is_some_and(|value| value["schemaVersion"].as_u64() == Some(2));
    let reason = known(&state["reason"])
        .and_then(|value| value["code"].as_str())
        .and_then(|code| copy["runtimeReasons"][code].as_str());
    let mut summary = Vec::new();
    let mut sections = Vec::new();
    if let Some(snapshot) = snapshot {
        if windows {
            summary.push(t("windowsHint").into());
        }
        summary.push(format!(
            "{}: {}",
            t("platform"),
            scalar(&snapshot["platform"], &t)
        ));
        summary.push(fact("observation", &snapshot["observation"], &t, |value| {
            format!(
                "{}: {} · {}: {}",
                t("elapsed"),
                scalar(&value["elapsedMillis"], &t),
                t("atomic"),
                scalar(&value["atomic"], &t)
            )
        }));
        summary.push(fact("cleanup", &snapshot["commandCleanup"], &t, |_| {
            t("noRetained").into()
        }));
        summary.push(t("unconfirmedSummary").into());
        let objects = &snapshot["objects"];
        summary.push(fact("interfaces", objects, &t, |value| {
            match value.as_array() {
                Some(values) if values.is_empty() => t("observedEmpty").into(),
                Some(values) => format!("{}: {}", t("total"), values.len()),
                None => t("unknown").into(),
            }
        }));
    }
    if reason.is_some() || snapshot.is_some() {
        sections.push(section(t("reason"), opened.get(&0), |_| {
            let mut details = reason.into_iter().map(str::to_owned).collect::<Vec<_>>();
            if let Some(snapshot) = snapshot {
                details.extend(fields(
                    &[
                        ("classification", &snapshot["classification"]),
                        ("phase", &snapshot["context"]["observationPhase"]),
                        ("ownInterfaces", &snapshot["context"]["ownInterfaces"]),
                        ("criteria", &snapshot["context"]["criteria"]),
                        ("history", &snapshot["context"]["repairHistory"]),
                    ],
                    &t,
                ));
                details.push(t("cleanupHint").into());
            }
            (details, Vec::new())
        }));
    }
    if let Some(snapshot) = snapshot {
        if windows {
            for (source, label) in [
                ("adapters", "adaptersSource"),
                ("addresses", "addressesSource"),
                ("routes4", "routes4Source"),
                ("routes6", "routes6Source"),
                ("ras", "rasSource"),
            ] {
                let value = &snapshot["sources"][source];
                sections.push(section(t(label), opened.get(&sections.len()), |pages| {
                    let mut facts = fields(
                        &[
                            ("completeness", &value["complete"]),
                            ("compartment", &value["compartment"]),
                        ],
                        &t,
                    );
                    facts.push(fact("sourceError", &value["error"], &t, |value| {
                        if value.is_null() {
                            t("noSourceError").into()
                        } else {
                            scalar(value, &t)
                        }
                    }));
                    (
                        facts,
                        vec![table("rows", &value["rows"], pages[0], &t, |row| {
                            windows_row(source, row, &t)
                        })],
                    )
                }));
            }
        } else if let Some(objects) = known(&snapshot["objects"]).and_then(Value::as_array) {
            for object in objects {
                sections.push(section(
                    &scalar(&object["interface"], &t),
                    opened.get(&sections.len()),
                    |pages| unix_object(object, pages, &t),
                ));
            }
        }
    }
    CoexReportModel {
        title: t("title").into(),
        hint: t("hint").into(),
        status: status.into(),
        stale: freshness == "stale",
        refresh: t(if busy {
            "loading"
        } else if windows {
            "retry"
        } else {
            "collect"
        })
        .into(),
        can_refresh: revision(state).is_some(),
        previous: t("previous").into(),
        next: t("next").into(),
        summary: strings(summary),
        sections: model(sections),
    }
}

fn unix_object(object: &Value, pages: &Pages, t: &Copy) -> (Vec<String>, Vec<CoexReportTable>) {
    let mut facts = fields(
        &[
            ("tunnel", &object["tunnel"]),
            ("virtualization", &object["virtualization"]),
        ],
        t,
    );
    facts.push(fact("identity", &object["stableIdentity"], t, |value| {
        if value.is_null() {
            t("noIdentity").into()
        } else {
            scalar(value, t)
        }
    }));
    let addresses = table("addresses", &object["addresses"], pages[0], t, |row| {
        format!(
            "{}/{}",
            scalar(&row["address"], t),
            scalar(&row["prefixLen"], t)
        )
    });
    let routes = table("routes", &object["routes"], pages[1], t, |row| {
        [
            scalar(&row["prefix"], t),
            fact("table", &row["table"], t, |value| {
                if value.is_null() {
                    t("noTableNumber").into()
                } else {
                    scalar(value, t)
                }
            }),
            fact("scope", &row["scope"], t, |value| {
                t(value.as_str().unwrap_or("unknown")).into()
            }),
            fact("role", &row["role"], t, |value| {
                t(value.as_str().unwrap_or("unknown")).into()
            }),
        ]
        .join(" · ")
    });
    let rules = table("rules", &object["policyRules"], pages[2], t, |row| {
        let mut facts = vec![format!(
            "{}: {}",
            t("priority"),
            scalar(&row["priority"], t)
        )];
        facts.extend(fields(
            &[
                ("lookupTable", &row["lookupTable"]),
                ("family", &row["addressFamily"]),
                ("association", &row["appliesToObject"]),
            ],
            t,
        ));
        facts.push(fact(
            "selector",
            &row["selectorScope"],
            t,
            |value| match value["kind"].as_str() {
                Some("global") => t("global").into(),
                Some("limited") => format!("{}: {}", t("limited"), scalar(&value["selector"], t)),
                _ => t("unknown").into(),
            },
        ));
        facts.join(" · ")
    });
    (facts, vec![addresses, routes, rules])
}

fn windows_interface(reference: &Value, t: &Copy) -> Vec<String> {
    fields(
        &[
            ("interface", &reference["alias"]),
            ("luid", &reference["luid"]),
            ("index", &reference["ifIndex"]),
        ],
        t,
    )
}

fn windows_row(source: &str, row: &Value, t: &Copy) -> String {
    if source == "ras" {
        return [
            fact("rasName", &row["name"], t, |value| scalar(value, t)),
            format!("{}: {}", t("allUsers"), scalar(&row["allUsers"], t)),
            fact("association", &row["interface"], t, |value| {
                windows_interface(value, t).join(" · ")
            }),
        ]
        .join(" · ");
    }
    let mut facts = windows_interface(&row["interface"], t);
    match source {
        "adapters" => facts.extend(fields(
            &[
                ("ifType", &row["ifType"]),
                ("description", &row["description"]),
            ],
            t,
        )),
        "addresses" => {
            facts.extend([scalar(&row["family"], t), scalar(&row["address"], t)]);
            facts.extend(fields(
                &[
                    ("prefixLength", &row["prefixLen"]),
                    ("scopeId", &row["scopeId"]),
                ],
                t,
            ));
        }
        _ => {
            facts.extend([scalar(&row["family"], t), scalar(&row["prefix"], t)]);
            facts.extend(fields(
                &[
                    ("nextHop", &row["nextHop"]),
                    ("nextHopScopeId", &row["nextHopScopeId"]),
                    ("routeMetric", &row["routeMetric"]),
                    ("interfaceMetric", &row["interfaceMetric"]),
                ],
                t,
            ));
        }
    }
    facts.join(" · ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use slint::Model;

    fn fixtures() -> Value {
        serde_json::from_str(include_str!(
            "../../../ui/src/contracts/coex-runtime.rust.fixture.json"
        ))
        .unwrap()
    }

    #[test]
    fn stale_report_keeps_its_facts_and_does_not_accept_an_older_event() {
        let fixture = fixtures();
        let states = &fixture["states"];
        let mut view = CoexView::default();
        assert!(view.accept(states["latest"].clone()));
        assert!(view.accept(states["staleBusy"].clone()));
        assert!(!view.accept(states["latest"].clone()));
        let state = view.state.as_ref().unwrap();
        assert_eq!(revision(state), Some(8));
        let model = project(state, Lang::EnUS, &BTreeMap::from([(0, Pages::default())]));
        assert!(model.stale);
        assert!(model.can_refresh);
        assert!(model.status.contains("Refresh queued"));
        assert!(model
            .sections
            .row_data(0)
            .unwrap()
            .facts
            .iter()
            .any(|text| { text.contains("A network event was observed.") }));
    }

    #[test]
    fn windows_reports_keep_unavailable_sources_separate_from_observed_rows() {
        let fixture = fixtures();
        let model = project(
            &fixture["states"]["windowsPartial"],
            Lang::EnUS,
            &BTreeMap::from([(1, Pages::default()), (2, Pages::default())]),
        );
        assert_eq!(model.sections.row_count(), 6);
        let adapters = model.sections.row_data(1).unwrap();
        let addresses = model.sections.row_data(2).unwrap();
        assert_eq!(adapters.title.as_str(), "Adapters");
        assert_eq!(addresses.title.as_str(), "Unicast Addresses");
        assert!(adapters
            .facts
            .iter()
            .any(|text| text.contains("fixture completeness unavailable")));
        assert!(addresses
            .facts
            .iter()
            .any(|text| text.contains("fixture permission unavailable")));
        assert!(addresses
            .tables
            .row_data(0)
            .unwrap()
            .lines
            .iter()
            .any(|text| { text.contains("Unknown") }));
    }
}
