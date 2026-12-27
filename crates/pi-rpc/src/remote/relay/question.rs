//! The question a session waits on, as its machine's list of sessions says
//! it: the one place that writes it and reads it, for the server, the phone's
//! host and the app. A client answers it by its id with `answer`.

use serde_json::{Value, json};

use crate::{UiMethod, UiRequest};

/// The letters of a question the list carries, its options included: it goes
/// to every client on each change of any session.
const QUESTION_LETTERS: usize = 1200;

/// The options it carries at most, and the longest id: an answer names it, so
/// it is never cut.
const OPTIONS_MOST: usize = 40;
const ID_MOST: usize = 256;

/// The question a session waits on, as its machine's list says it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Question {
    /// Names it in an answer.
    pub id: String,
    /// `select`, `confirm`, `input` or `editor`.
    pub method: String,
    pub title: String,
    pub message: String,
    pub options: Vec<String>,
    /// When it arrived there (Unix ms).
    pub asked: Option<u64>,
    /// It is longer than this says: it can't be answered from here.
    pub cut: bool,
}

impl Question {
    /// The dialog `request`, which arrived at `asked`; none for what isn't
    /// one.
    pub fn of(request: &UiRequest, asked: u64) -> Option<Self> {
        let (method, title, message, options) = match &request.method {
            UiMethod::Select { title, options } => ("select", title, "", options.as_slice()),
            UiMethod::Confirm { title, message } => ("confirm", title, message.as_str(), &[][..]),
            UiMethod::Input { title, .. } => ("input", title, "", &[][..]),
            UiMethod::Editor { title, .. } => ("editor", title, "", &[][..]),
            _ => return None,
        };
        Self {
            id: request.id.clone(),
            method: method.into(),
            title: title.clone(),
            message: message.into(),
            options: options.to_vec(),
            asked: Some(asked),
            cut: false,
        }
        .fit()
    }

    /// The one an entry of a machine's list carries. That machine may run any
    /// version, so it is checked and cut again; none when it isn't whole.
    pub fn parse(value: &Value) -> Option<Self> {
        let text = |field: &str| value[field].as_str().unwrap_or_default().to_string();
        let options = value["options"].as_array().into_iter().flatten();
        let method = text("method");
        if !["select", "confirm", "input", "editor"].contains(&method.as_str()) {
            return None;
        }
        Self {
            id: text("id"),
            method,
            title: text("title"),
            message: text("message"),
            options: options
                .map(|option| option.as_str().map(str::to_string))
                .collect::<Option<_>>()?,
            asked: value["asked"].as_u64(),
            cut: value["cut"] == true,
        }
        .fit()
    }

    fn fit(mut self) -> Option<Self> {
        if self.id.is_empty() || self.id.len() > ID_MOST {
            return None;
        }
        let mut left = QUESTION_LETTERS;
        let mut over = self.options.len() > OPTIONS_MOST;
        for text in [&mut self.title, &mut self.message]
            .into_iter()
            .chain(&mut self.options)
        {
            if let Some((end, _)) = text.char_indices().nth(left) {
                text.truncate(end);
                text.push('…');
                over = true;
            }
            left = left.saturating_sub(text.chars().count());
        }
        if over {
            // Part of a list would pass for all of it.
            self.options.clear();
            self.cut = true;
        }
        Some(self)
    }

    /// What a server's list says to its clients.
    pub fn to_json(&self) -> Value {
        let mut value = json!({"id": self.id, "method": self.method, "title": self.title,
            "asked": self.asked});
        if !self.message.is_empty() {
            value["message"] = json!(self.message);
        }
        if !self.options.is_empty() {
            value["options"] = json!(self.options);
        }
        if self.cut {
            value["cut"] = json!(true);
        }
        value
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asks(value: Value) -> Question {
        Question::parse(&value).unwrap()
    }

    #[test]
    fn a_question_from_any_machine_is_cut_to_size_and_says_so() {
        let long = "é".repeat(QUESTION_LETTERS);
        let whole = asks(json!({"id": "q", "method": "confirm", "title": "", "message": long}));
        assert!(!whole.cut, "exactly as long as it may be");
        assert_eq!(Question::parse(&whole.to_json()), Some(whole));

        let cut = asks(json!({"id": "q", "method": "select", "title": long, "options": ["A"]}));
        assert!(cut.cut && cut.options.is_empty(), "no part of a list");
        let more = asks(json!({"id": "q", "method": "input", "title": format!("{long}é")}));
        assert_eq!(more.title, format!("{long}…"));
        let many = vec!["A"; OPTIONS_MOST + 1];
        assert!(asks(json!({"id": "q", "method": "select", "options": many})).cut);

        for bad in [
            json!(null),
            json!("q"),
            json!({"method": "confirm", "title": "no id"}),
            json!({"id": "x".repeat(ID_MOST + 1), "method": "confirm"}),
            json!({"id": "q", "method": "notify"}),
            json!({"id": "q", "method": "select", "options": ["A", 1]}),
        ] {
            assert_eq!(Question::parse(&bad), None, "{bad}");
        }
    }
}
