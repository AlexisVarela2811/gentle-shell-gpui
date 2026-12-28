//! Questions with options as Pi's dialogs, one after another, with the words
//! and rounds of Gentle Shell's `ask_user_question`.

use serde_json::Value;

use super::{Answer, Dialog};

const OWN_WORDS: &str = "Type something.";
const DONE: &str = "Done";

/// The questions of one call and where the user is in them.
pub(super) struct Questions {
    questions: Vec<Value>,
    at: usize,
    answers: Vec<Given>,
    /// Which options of the current question are chosen, when it takes many.
    chosen: Vec<bool>,
    typing: bool,
}

/// The answer to one question.
pub(super) struct Given {
    pub question: String,
    /// The labels of the options chosen.
    pub chosen: Vec<String>,
    pub own_words: Option<String>,
}

pub(super) enum Next {
    Ask(Dialog),
    /// Every answer, in the order of the questions.
    Answered(Vec<Given>),
    Cancelled,
}

impl Questions {
    /// `questions` as `{question, header, multiSelect, options: [{label}]}`.
    pub fn new(questions: &Value) -> Self {
        Self {
            questions: questions.as_array().cloned().unwrap_or_default(),
            at: 0,
            answers: Vec::new(),
            chosen: Vec::new(),
            typing: false,
        }
    }

    /// The dialog to show now.
    pub fn next(&mut self) -> Next {
        let Some(question) = self.questions.get(self.at) else {
            return Next::Answered(std::mem::take(&mut self.answers));
        };
        let text = question["question"].as_str().unwrap_or_default();
        let title = match question["header"].as_str() {
            Some(header) => format!("{header}: {text}"),
            None => text.to_string(),
        };
        if self.typing {
            return Next::Ask(Dialog::Input {
                title,
                placeholder: "Type your answer",
            });
        }
        let mut options = labels(question);
        if question["multiSelect"] == true {
            self.chosen.resize(options.len(), false);
            for (label, chosen) in options.iter_mut().zip(&self.chosen) {
                *label = format!("[{}] {label}", if *chosen { "x" } else { " " });
            }
            options.push(DONE.into());
        }
        options.push(OWN_WORDS.into());
        Next::Ask(Dialog::Select { title, options })
    }

    /// Takes the answer to the last dialog, and gives what comes next.
    pub fn answer(&mut self, answer: Answer) -> Next {
        let Answer::Value(answer) = answer else {
            return Next::Cancelled;
        };
        let Some(question) = self.questions.get(self.at) else {
            return Next::Cancelled;
        };
        let labels = labels(question);
        let many = question["multiSelect"] == true;
        let mut chosen: Vec<String> = labels
            .iter()
            .zip(&self.chosen)
            .filter(|(_, chosen)| **chosen)
            .map(|(label, _)| label.clone())
            .collect();
        let mut own_words = None;
        if self.typing {
            if answer.trim().is_empty() {
                return Next::Cancelled;
            }
            own_words = Some(answer);
        } else if answer == OWN_WORDS {
            self.typing = true;
            return self.next();
        } else if !many {
            chosen = vec![answer];
        } else if answer != DONE {
            // A round of the marks: `[x] label` or `[ ] label`.
            let label = answer.get(4..).unwrap_or_default();
            let Some(at) = labels.iter().position(|known| known == label) else {
                return Next::Cancelled;
            };
            self.chosen[at] = !self.chosen[at];
            return self.next();
        }
        let text = question["question"].as_str().unwrap_or_default();
        self.answers.push(Given {
            question: text.into(),
            chosen,
            own_words,
        });
        self.at += 1;
        self.chosen.clear();
        self.typing = false;
        self.next()
    }
}

fn labels(question: &Value) -> Vec<String> {
    let options = question["options"].as_array().into_iter().flatten();
    options
        .filter_map(|option| Some(option["label"].as_str()?.to_string()))
        .collect()
}
