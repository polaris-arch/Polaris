use polaris_config_engine::user_config::auto_select::configured_test_url;
use polaris_store::{
    speed_test_slot_cap, PERIODIC_SPEED_TEST_ENABLED_DEFAULT, SPEED_TEST_CONCURRENCY_MIN,
};

use super::{
    choice_row, input_row, platform, toggle_row, words, Field, Kind, Lang, NetworkSettingGroup,
    NetworkSettingsIntent, Platform, State, Value,
};
use crate::runtime::measurement_scheduler::MeteredPolicy;

const METERED_POLICIES: [MeteredPolicy; 3] = [
    MeteredPolicy::Reduced,
    MeteredPolicy::Pause,
    MeteredPolicy::Normal,
];

pub(super) fn group(
    lang: Lang,
    view: &Value,
    platform: Platform,
    state: &State,
) -> NetworkSettingGroup {
    let text = |key| words(lang, &["settings", "network", key]);
    let proxy = |key| words(lang, &["settings", "advanced", key]);
    let mut url = input_row(
        Field::SpeedUrl,
        Kind::Text,
        text("speedTestUrl"),
        text("speedTestUrlDesc"),
        view["speedTestUrl"].as_str().unwrap_or_default().to_owned(),
        true,
        state,
    );
    url.placeholder = configured_test_url(None).into();
    let mut concurrency = input_row(
        Field::SpeedConcurrency,
        Kind::Text,
        text("speedTestConcurrency"),
        text("speedTestConcurrencyDesc"),
        view["speedTestConcurrency"]
            .as_u64()
            .map_or_else(String::new, |n| n.to_string()),
        true,
        state,
    );
    concurrency.placeholder = text("speedTestConcurrencyAuto").into();
    let max = text("speedTestConcurrencyMax")
        .replace("{{max}}", &speed_test_slot_cap(platform).to_string());
    concurrency.description = format!("{}\n{max}", concurrency.description).into();
    let policy = MeteredPolicy::parse(view["speedTestMeteredPolicy"].as_str());
    let selection = METERED_POLICIES
        .iter()
        .position(|option| *option == policy)
        .unwrap_or_default() as i32;
    super::group(
        text("updateAndSpeedTest"),
        vec![
            toggle_row(
                Field::MainSessionViaProxy,
                proxy("mainSessionViaProxy"),
                proxy("mainSessionViaProxyDesc"),
                view["mainSessionViaProxy"].as_bool() != Some(false),
                true,
            ),
            url,
            toggle_row(
                Field::SpeedPeriodic,
                text("periodicSpeedTest"),
                text("periodicSpeedTestDesc"),
                view["periodicSpeedTestEnabled"]
                    .as_bool()
                    .unwrap_or(PERIODIC_SPEED_TEST_ENABLED_DEFAULT),
                true,
            ),
            choice_row(
                Field::SpeedMeteredPolicy,
                text("meteredPolicy"),
                text("meteredPolicyDesc"),
                selection,
                &[
                    text("meteredReduced"),
                    text("meteredPause"),
                    text("meteredNormal"),
                ],
                true,
            ),
            concurrency,
        ],
    )
}

pub(super) fn app_patch(intent: &NetworkSettingsIntent) -> Option<Option<(&'static str, Value)>> {
    let field = intent.field;
    let patch = match field {
        Field::MainSessionViaProxy => parse_toggle("mainSessionViaProxy", &intent.value),
        Field::SpeedPeriodic => parse_toggle("periodicSpeedTestEnabled", &intent.value),
        Field::SpeedMeteredPolicy => intent
            .value
            .parse::<usize>()
            .ok()
            .and_then(|index| METERED_POLICIES.get(index))
            .map(|policy| ("speedTestMeteredPolicy", Value::from(policy.as_str()))),
        Field::SpeedConcurrency => parse_concurrency(&intent.value, platform())
            .map(|value| ("speedTestConcurrency", value)),
        _ => return None,
    };
    Some(patch)
}

fn parse_toggle(key: &'static str, input: &str) -> Option<(&'static str, Value)> {
    Some((key, Value::from(input.parse::<bool>().ok()?)))
}

fn parse_concurrency(input: &str, platform: Platform) -> Option<Value> {
    let input = input.trim();
    if input.is_empty() {
        return Some(Value::Null);
    }
    if !input.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let allowed = SPEED_TEST_CONCURRENCY_MIN..=speed_test_slot_cap(platform) as u64;
    let concurrency = input.parse::<u64>().ok()?;
    allowed.contains(&concurrency).then(|| concurrency.into())
}

pub(super) fn concurrency_problem(lang: Lang, platform: Platform) -> String {
    words(
        lang,
        &["settings", "network", "speedTestConcurrencyInvalid"],
    )
    .replace("{{min}}", &SPEED_TEST_CONCURRENCY_MIN.to_string())
    .replace("{{max}}", &speed_test_slot_cap(platform).to_string())
}
