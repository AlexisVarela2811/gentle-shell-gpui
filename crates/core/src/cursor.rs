//! Settings shared by the cursor picker and action surfaces.
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub selected: String,
    pub size: u32,
    pub speed: f32,
    pub opacity: f32,
    pub trail: bool,
    pub agents: BTreeMap<String, String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            selected: "petal".into(),
            size: 36,
            speed: 1.,
            opacity: 1.,
            trail: true,
            agents: BTreeMap::new(),
        }
    }
}

impl Settings {
    pub fn normalized(mut self) -> Self {
        self.size = self.size.clamp(20, 80);
        self.speed = if self.speed.is_finite() {
            self.speed.clamp(0.5, 2.)
        } else {
            1.
        };
        self.opacity = if self.opacity.is_finite() {
            self.opacity.clamp(0.2, 1.)
        } else {
            1.
        };
        self
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Action {
    Click,
    Typing,
    Scroll,
    Move,
    Idle,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partial_settings_keep_defaults_and_bound_render_cost() {
        let settings: Settings = serde_json::from_str(
            r#"{"size":999999,"speed":0,"opacity":3,"agents":{"red":"spark"}}"#,
        )
        .unwrap();
        let bounded = settings.normalized();
        assert_eq!(bounded.selected, "petal");
        assert!(bounded.trail);
        assert_eq!(bounded.agents["red"], "spark");
        assert_eq!(
            (bounded.size, bounded.speed, bounded.opacity),
            (80, 0.5, 1.)
        );
        let other = Settings {
            size: 0,
            speed: 99.,
            opacity: -1.,
            ..bounded
        }
        .normalized();
        assert_eq!((other.size, other.speed, other.opacity), (20, 2., 0.2));
    }
}
