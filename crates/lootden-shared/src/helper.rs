//! Bandit, LootDen's AI gaming helper: a chat that helps with the game you're playing or looking
//! at. An admin sets up the AI provider on the server; each person can switch Bandit off, and kid
//! profiles only get him once a grown-up switches him on for them. Port of the TS
//! `packages/shared/src/helper.ts`.

use serde::{Deserialize, Serialize};

pub const HELPER_NAME: &str = "Bandit";

/// Bandit's raccoon (a built avatar seed): Neon fur, Laser grid, gaming headset.
pub const HELPER_AVATAR: &str = "b-11-9-0-3-3";
/// The same raccoon while he's thinking (curious eyes).
pub const HELPER_AVATAR_THINKING: &str = "b-11-9-5-3-3";

/// Anthropic's prices in US dollars per million tokens.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HelperPrice {
    pub input: f64,
    pub output: f64,
    pub cache_read: f64,
    pub cache_write: f64,
}

/// Which web search and fetch tools a model takes: the newer ones that filter results, or the basic ones.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WebTools {
    Dynamic,
    Basic,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HelperModel {
    pub id: &'static str,
    pub name: &'static str,
    pub note: &'static str,
    pub price: HelperPrice,
    pub web_tools: WebTools,
}

/// Models an admin can pick from. The first is the default. Costs shown in LootDen are estimates
/// from these and the token counts the API reports.
pub const HELPER_MODELS: [HelperModel; 3] = [
    HelperModel {
        id: "claude-opus-5-5",
        name: "Claude Opus 5.5",
        note: "Smartest answers",
        price: HelperPrice {
            input: 4.0,
            output: 20.0,
            cache_read: 0.2,
            cache_write: 5.0,
        },
        web_tools: WebTools::Dynamic,
    },
    HelperModel {
        id: "claude-sonnet-5-5",
        name: "Claude Sonnet 5.5",
        note: "Fast and clever, about half the price",
        price: HelperPrice {
            input: 2.0,
            output: 10.0,
            cache_read: 0.2,
            cache_write: 2.5,
        },
        web_tools: WebTools::Dynamic,
    },
    HelperModel {
        id: "claude-haiku-5-5",
        name: "Claude Haiku 5.5",
        note: "Quickest and cheapest by far",
        price: HelperPrice {
            input: 0.1,
            output: 0.5,
            cache_read: 0.01,
            cache_write: 0.125,
        },
        web_tools: WebTools::Basic,
    },
];

pub const DEFAULT_HELPER_MODEL: &str = HELPER_MODELS[0].id;

pub fn helper_model(id: &str) -> Option<&'static HelperModel> {
    HELPER_MODELS.iter().find(|m| m.id == id)
}

/// US dollars per web search (Anthropic's price: $10 per 1,000). Reading a page costs only its tokens.
pub const HELPER_SEARCH_PRICE: f64 = 0.01;
pub const DEFAULT_HELPER_MAX_SEARCHES: i64 = 3;
pub const HELPER_MAX_SEARCHES_LIMIT: i64 = 10;

/// Where Bandit may search and read for kid profiles: official game and store sites, and wikis
/// about games. Subdomains count too (minecraft.wiki covers www.minecraft.wiki).
pub const KID_HELPER_SITES: [&str; 13] = [
    "store.steampowered.com",
    "nintendo.com",
    "playstation.com",
    "xbox.com",
    "minecraft.net",
    "minecraft.wiki",
    "roblox.com",
    "pokemon.com",
    "lego.com",
    "fandom.com",
    "wikipedia.org",
    "commonsensemedia.org",
    "pbskids.org",
];

/// How long answers may get, as the most tokens one answer can use (thinking included).
pub fn helper_answer_tokens(length: &str) -> Option<i64> {
    match length {
        "short" => Some(2000),
        "medium" => Some(6000),
        "long" => Some(16000),
        _ => None,
    }
}

/// How hard the model thinks before answering: more thinking is smarter, slower and costs more.
pub const HELPER_EFFORTS: [&str; 3] = ["low", "medium", "high"];

/// Messages a person can send a day when the admin hasn't changed it. 0 means no limit.
pub const DEFAULT_HELPER_DAILY_LIMIT: i64 = 50;
pub const DEFAULT_HELPER_KID_DAILY_LIMIT: i64 = 20;

/// Longest message a person can send (UTF-16 units, like JS), and how much of the chat goes back
/// to the AI each time.
pub const HELPER_MAX_MESSAGE: usize = 2000;
pub const HELPER_MAX_TURNS: usize = 20;

/// A JS number: whole values without a fraction (5, not 5.0).
fn js_f64<S: serde::Serializer>(v: &f64, s: S) -> Result<S::Ok, S::Error> {
    if v.fract() == 0.0 && v.abs() < 1e15 {
        s.serialize_i64(*v as i64)
    } else {
        s.serialize_f64(*v)
    }
}

/// The server's AI settings as an admin sees them. The API key comes back masked.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HelperSettings {
    pub enabled: bool,
    /// Always "anthropic".
    pub provider: String,
    pub api_key: String,
    pub model: String,
    pub effort: String,
    pub answer_length: String,
    /// Messages per person per day; 0 is unlimited. A person's own limit wins.
    pub daily_limit: i64,
    /// The same for kid profiles.
    pub kid_daily_limit: i64,
    /// US dollars a month; once this month's estimated spend reaches it, Bandit pauses until next month. 0: no budget.
    #[serde(serialize_with = "js_f64")]
    pub monthly_budget: f64,
    /// Bandit may search the web and read pages (including links people paste).
    pub web_search: bool,
    /// Most web searches for one question (1 to 10).
    pub max_searches: i64,
    /// Kid profiles may search too, on KID_HELPER_SITES only.
    pub kids_web_search: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HelperSettingsView {
    pub settings: HelperSettings,
    /// The key comes from ANTHROPIC_API_KEY instead of the settings.
    pub key_from_environment: bool,
    /// A key is set and the helper is switched on.
    pub ready: bool,
    /// This month's budget is used up.
    pub paused: bool,
}

/// One person's line in the month's usage report.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HelperUsagePerson {
    pub user_id: i64,
    pub name: String,
    pub avatar: String,
    pub kid: bool,
    /// The parent's switch, and whether it's the default.
    pub allowed: bool,
    pub is_default: bool,
    /// Their own daily limit; null uses the server's (effectiveLimit).
    pub daily_limit: Option<i64>,
    pub effective_limit: i64,
    pub today: i64,
    pub messages: i64,
    pub input_tokens: i64,
    pub output_tokens: i64,
    /// Web searches this month.
    pub searches: i64,
    #[serde(serialize_with = "js_f64")]
    pub cost: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HelperUsageDay {
    pub day: String,
    pub messages: i64,
    #[serde(serialize_with = "js_f64")]
    pub cost: f64,
}

/// What Bandit cost this month, for the admin.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HelperUsageReport {
    /// YYYY-MM, in the household's time zone.
    pub month: String,
    /// Estimated US dollars this month.
    #[serde(serialize_with = "js_f64")]
    pub spent: f64,
    #[serde(serialize_with = "js_f64")]
    pub budget: f64,
    pub paused: bool,
    pub messages: i64,
    pub searches: i64,
    pub people: Vec<HelperUsagePerson>,
    pub days: Vec<HelperUsageDay>,
}

/// Whether Bandit shows for the signed-in person, and why not.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HelperStatus {
    /// The server has an AI set up and switched on.
    pub configured: bool,
    /// An admin lets this person use Bandit (kid profiles: off until a grown-up allows it).
    pub allowed: bool,
    /// The person's own switch.
    pub enabled: bool,
    /// configured && allowed && enabled (he may still be paused or out of messages).
    pub available: bool,
    pub kid: bool,
    /// Messages left today; null when there's no limit.
    pub remaining: Option<i64>,
    /// The monthly budget is used up, so Bandit rests until next month.
    pub paused: bool,
}

/// An admin's switch for one person.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HelperAccess {
    pub allowed: bool,
    /// True when no admin has set it, so the default applies.
    pub is_default: bool,
    /// This person's own daily message limit (0: no limit); null uses the server's.
    pub daily_limit: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HelperChatMessage {
    /// "user" or "assistant".
    pub role: String,
    pub content: String,
}

/// Grown-ups get Bandit unless an admin says no; kids only when an admin says yes.
pub fn helper_allowed(setting: Option<bool>, kid: bool) -> bool {
    setting.unwrap_or(!kid)
}

/// Starter questions, so a controller player can ask something without typing.
pub fn helper_suggestions(game_title: Option<&str>, kid: bool) -> Vec<String> {
    match (game_title, kid) {
        (Some(t), true) => vec![
            format!("What's {t} about?"),
            "Give me a tip for beginners".into(),
            "I'm stuck, can you help?".into(),
            "Is there a fun secret to find?".into(),
        ],
        (Some(t), false) => vec![
            format!("Beginner tips for {t}"),
            "I'm stuck. Help without big spoilers".into(),
            "Best settings for a handheld".into(),
            "What should I do next?".into(),
        ],
        (None, true) => vec![
            "Pick a game for me to play".into(),
            "Tell me a gaming joke".into(),
            "How do I get better at games?".into(),
        ],
        (None, false) => vec![
            "What should I play next?".into(),
            "Suggest a co-op game for tonight".into(),
            "How do I fix stutter in PC games?".into(),
        ],
    }
}

/// Token counts one answer used, as the API reports them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HelperTokens {
    pub input: i64,
    pub output: i64,
    pub cache_read: i64,
    pub cache_write: i64,
    /// Web searches the answer made.
    pub searches: i64,
}

/// Estimated US dollars for one answer. Unknown models are priced like the default (the most expensive listed).
pub fn helper_cost(model: &str, t: &HelperTokens) -> f64 {
    let p = HELPER_MODELS
        .iter()
        .find(|m| model.starts_with(m.id))
        .unwrap_or(&HELPER_MODELS[0])
        .price;
    (t.input as f64 * p.input
        + t.output as f64 * p.output
        + t.cache_read as f64 * p.cache_read
        + t.cache_write as f64 * p.cache_write)
        / 1_000_000.0
        + t.searches as f64 * HELPER_SEARCH_PRICE
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prices_answers_with_searches_and_unknown_models_like_the_default() {
        let t = HelperTokens {
            input: 1000,
            output: 200,
            searches: 2,
            ..Default::default()
        };
        let cost = helper_cost("claude-sonnet-5-5", &t);
        assert!((cost - ((1000.0 * 2.0 + 200.0 * 10.0) / 1e6 + 0.02)).abs() < 1e-9);
        assert_eq!(helper_cost("claude-new-9", &t), helper_cost("claude-opus-5-5", &t));
        // A dated id is priced as its family.
        assert_eq!(
            helper_cost("claude-haiku-5-5-20261201", &t),
            helper_cost("claude-haiku-5-5", &t)
        );
    }

    #[test]
    fn kids_need_a_yes_and_grown_ups_a_no() {
        assert!(helper_allowed(None, false));
        assert!(!helper_allowed(None, true));
        assert!(helper_allowed(Some(true), true));
        assert!(!helper_allowed(Some(false), false));
    }

    #[test]
    fn budgets_serialize_like_js_numbers() {
        let day = HelperUsageDay {
            day: "2026-12-20".into(),
            messages: 1,
            cost: 5.0,
        };
        assert_eq!(
            serde_json::to_string(&day).unwrap(),
            r#"{"day":"2026-12-20","messages":1,"cost":5}"#
        );
    }
}
