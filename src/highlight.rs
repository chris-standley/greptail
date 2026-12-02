//! Highlighting rules: colour whole lines that match a pattern. Grep and
//! Tail share the same rules.

use eframe::egui::Color32;
use grep_regex::RegexMatcher;

use crate::search::{self, SearchOptions};
use grep_matcher::Matcher;

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Rule {
    pub enabled: bool,
    pub pattern: String,
    pub regex: bool,
    pub match_case: bool,
    pub text: Color32,
    pub background: Color32,
    /// Beep when a new line in a followed file matches.
    pub alert: bool,
}

impl Default for Rule {
    fn default() -> Self {
        Self {
            enabled: true,
            pattern: String::new(),
            regex: false,
            match_case: false,
            text: Color32::WHITE,
            background: Color32::from_rgb(160, 30, 30),
            alert: false,
        }
    }
}

impl Rule {
    fn new(pattern: &str, text: Color32, background: Color32) -> Self {
        Self {
            pattern: pattern.into(),
            text,
            background,
            ..Default::default()
        }
    }

    pub fn defaults() -> Vec<Rule> {
        vec![
            Rule::new("ERROR", Color32::WHITE, Color32::from_rgb(150, 30, 30)),
            Rule::new("WARN", Color32::BLACK, Color32::from_rgb(230, 170, 50)),
        ]
    }

    fn matcher(&self) -> Result<RegexMatcher, String> {
        search::build_matcher(&SearchOptions {
            pattern: self.pattern.clone(),
            regex: self.regex,
            match_case: self.match_case,
            ..Default::default()
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Style {
    pub text: Color32,
    pub background: Color32,
}

/// Rules compiled for matching. Rebuilt whenever the rules change.
#[derive(Default)]
pub struct Compiled {
    source: Vec<Rule>,
    matchers: Vec<(RegexMatcher, Style, bool)>,
    /// Problems with individual rules, by rule index.
    pub errors: Vec<(usize, String)>,
}

impl Compiled {
    /// Recompiles if `rules` differ from what was compiled last time.
    pub fn update(&mut self, rules: &[Rule]) {
        if self.source == rules {
            return;
        }
        self.source = rules.to_vec();
        self.matchers.clear();
        self.errors.clear();
        for (i, rule) in rules.iter().enumerate() {
            if !rule.enabled || rule.pattern.is_empty() {
                continue;
            }
            match rule.matcher() {
                Ok(m) => self.matchers.push((
                    m,
                    Style {
                        text: rule.text,
                        background: rule.background,
                    },
                    rule.alert,
                )),
                Err(e) => self.errors.push((i, e)),
            }
        }
    }

    /// The style of the first rule that matches `line`.
    pub fn style_for(&self, line: &str) -> Option<Style> {
        self.matchers
            .iter()
            .find(|(m, _, _)| m.is_match(line.as_bytes()).unwrap_or(false))
            .map(|(_, s, _)| *s)
    }

    /// Whether any rule that asks for an alert matches `line`.
    pub fn alerts_on(&self, line: &str) -> bool {
        self.matchers
            .iter()
            .any(|(m, _, alert)| *alert && m.is_match(line.as_bytes()).unwrap_or(false))
    }
}

/// Rules as text for sharing (RON), as written by Export.
pub fn rules_to_string(rules: &[Rule]) -> String {
    ron::ser::to_string_pretty(rules, ron::ser::PrettyConfig::default()).unwrap_or_default()
}

/// Reads rules written by `rules_to_string`.
pub fn rules_from_str(text: &str) -> Result<Vec<Rule>, String> {
    ron::from_str(text).map_err(|e| format!("Not a Greptail rules file: {e}"))
}

/// Adds `new` rules that aren't already in `rules`. Returns how many were added.
pub fn merge_rules(rules: &mut Vec<Rule>, new: Vec<Rule>) -> usize {
    let mut added = 0;
    for rule in new {
        if !rules.contains(&rule) {
            rules.push(rule);
            added += 1;
        }
    }
    added
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rules_round_trip_and_merge() {
        let mut rules = Rule::defaults();
        let text = rules_to_string(&rules);
        assert_eq!(rules_from_str(&text).unwrap(), rules);
        assert!(rules_from_str("not rules").is_err());

        let extra = Rule {
            pattern: "timeout".into(),
            alert: true,
            ..Default::default()
        };
        let mut incoming = Rule::defaults();
        incoming.push(extra.clone());
        assert_eq!(merge_rules(&mut rules, incoming), 1);
        assert_eq!(rules.last(), Some(&extra));
    }

    #[test]
    fn first_matching_rule_wins() {
        let rules = vec![
            Rule::new("fatal", Color32::RED, Color32::BLACK),
            Rule::new("error", Color32::WHITE, Color32::RED),
        ];
        let mut c = Compiled::default();
        c.update(&rules);
        assert_eq!(c.style_for("FATAL error").unwrap().text, Color32::RED);
        assert_eq!(c.style_for("an Error").unwrap().text, Color32::WHITE);
        assert_eq!(c.style_for("all good"), None);
    }

    #[test]
    fn disabled_empty_and_case_sensitive_rules() {
        let mut rules = vec![
            Rule::new("error", Color32::WHITE, Color32::RED),
            Rule::new("", Color32::WHITE, Color32::BLUE),
        ];
        rules[0].match_case = true;
        let mut c = Compiled::default();
        c.update(&rules);
        assert_eq!(c.style_for("ERROR"), None);
        assert!(c.style_for("error").is_some());

        rules[0].enabled = false;
        c.update(&rules);
        assert_eq!(c.style_for("error"), None);
    }

    #[test]
    fn alerts_come_from_any_matching_alert_rule() {
        let mut rules = vec![
            Rule::new("error", Color32::WHITE, Color32::RED),
            Rule::new("disk", Color32::WHITE, Color32::BLUE),
        ];
        rules[1].alert = true;
        let mut c = Compiled::default();
        c.update(&rules);
        assert!(!c.alerts_on("error in network"));
        // The first rule decides the colour, but the second still alerts.
        assert!(c.alerts_on("error: disk full"));
        assert_eq!(
            c.style_for("error: disk full").unwrap().background,
            Color32::RED
        );
    }

    #[test]
    fn regex_rules_and_errors() {
        let mut rules = vec![Rule::new(r"\d{3} ms", Color32::WHITE, Color32::RED)];
        rules[0].regex = true;
        rules.push(Rule {
            regex: true,
            ..Rule::new("(", Color32::WHITE, Color32::RED)
        });
        let mut c = Compiled::default();
        c.update(&rules);
        assert!(c.style_for("took 250 ms").is_some());
        assert!(c.style_for("took 25 ms").is_none());
        assert_eq!(c.errors.len(), 1);
        assert_eq!(c.errors[0].0, 1);
    }
}
