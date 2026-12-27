//! Answers the deployment engine's questions with VEGA's dialogs.
//!
//! The engine runs on Tokio and asks through the [`Prompter`] trait. Each
//! question is sent to the workspace window, which shows it and replies
//! through a oneshot channel.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use deployment::known_hosts::{HostKeyAnswer, HostKeyQuestion, HostKeyQuestionKind};
use deployment::prompt::{
    CertAnswer, ConflictDecision, ConflictQuestion, Level, Prompter, SecretAnswer, SecretKind,
    SecretRequest,
};
use futures::channel::{mpsc, oneshot};

pub(crate) enum Request {
    Secret {
        request: SecretRequest,
        reply: oneshot::Sender<Option<SecretAnswer>>,
    },
    /// A question answered by picking one of `answers`; replies with the index.
    Choice {
        level: Level,
        message: String,
        detail: String,
        answers: Vec<String>,
        reply: oneshot::Sender<usize>,
    },
    Diff {
        old: PathBuf,
        new: PathBuf,
        reply: oneshot::Sender<()>,
    },
    Notify {
        level: Level,
        message: String,
    },
}

pub(crate) struct WindowPrompter {
    requests: mpsc::UnboundedSender<Request>,
    /// One password question at a time; the answer is reused by connections
    /// that asked for the same login meanwhile (see [`Prompter::secret`]).
    last_secret: futures::lock::Mutex<Option<RecentSecret>>,
}

struct RecentSecret {
    key: String,
    answer: Option<SecretAnswer>,
    at: Instant,
}

/// How long an answer is reused for connections opened at the same time.
const REUSE_SECRET_FOR: Duration = Duration::from_secs(20);

impl WindowPrompter {
    pub fn new() -> (Self, mpsc::UnboundedReceiver<Request>) {
        let (requests, receiver) = mpsc::unbounded();
        (
            Self {
                requests,
                last_secret: futures::lock::Mutex::new(None),
            },
            receiver,
        )
    }

    /// Asks a multiple-choice question. Returns `None` if the window is gone.
    async fn choose(
        &self,
        level: Level,
        message: String,
        detail: String,
        answers: &[&str],
    ) -> Option<usize> {
        let (reply, response) = oneshot::channel();
        self.requests
            .unbounded_send(Request::Choice {
                level,
                message,
                detail,
                answers: answers.iter().map(|answer| answer.to_string()).collect(),
                reply,
            })
            .ok()?;
        response.await.ok()
    }
}

#[async_trait]
impl Prompter for WindowPrompter {
    /// Several connections can ask for the same password at once (the Remote
    /// Host panel opens a few). They wait for each other, and a fresh answer
    /// is reused instead of asking again, unless the server rejected it.
    async fn secret(&self, request: &SecretRequest) -> Option<SecretAnswer> {
        let mut last = self.last_secret.lock().await;
        let key = format!(
            "{:?}|{}|{}",
            request.kind, request.server_name, request.target
        );
        if request.error.is_none()
            && let Some(recent) = last.as_ref()
            && recent.key == key
            && recent.at.elapsed() < REUSE_SECRET_FOR
        {
            return recent.answer.clone();
        }
        let (reply, response) = oneshot::channel();
        self.requests
            .unbounded_send(Request::Secret {
                request: request.clone(),
                reply,
            })
            .ok()?;
        let answer = response.await.ok().flatten();
        *last = Some(RecentSecret {
            key,
            answer: answer.clone(),
            at: Instant::now(),
        });
        answer
    }

    /// PhpStorm's "Connecting To Remote Host" question, in its words.
    async fn host_key(&self, question: &HostKeyQuestion) -> HostKeyAnswer {
        let host = if question.port == 22 {
            question.host.clone()
        } else {
            format!("[{}]:{}", question.host, question.port)
        };
        let key = format!(
            "{} key fingerprint is {}.",
            question.key_type, question.fingerprint
        );
        let (level, detail, answers): (Level, String, &[&str]) = match question.kind {
            HostKeyQuestionKind::Revoked => (
                Level::Error,
                format!("The host key of '{host}' has been revoked.\n{key}"),
                &["Cancel"],
            ),
            HostKeyQuestionKind::Changed => (
                Level::Error,
                format!(
                    "WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED!\nSomeone could be eavesdropping on you right now, or the host key of '{host}' has just been changed.\n{key}\n\nAre you sure you want to continue connecting?"
                ),
                &["OK", "Cancel"],
            ),
            HostKeyQuestionKind::Unknown => (
                Level::Info,
                format!(
                    "The authenticity of host '{host}' cannot be established.\n{key}\n\nAre you sure you want to continue connecting?"
                ),
                &["OK", "Cancel"],
            ),
        };
        let choice = self
            .choose(
                level,
                "Connecting To Remote Host".to_string(),
                detail,
                answers,
            )
            .await;
        match (question.kind, choice) {
            // OK on a new host trusts it for good; on a changed key only this time.
            (HostKeyQuestionKind::Unknown, Some(0)) => HostKeyAnswer::Remember,
            (HostKeyQuestionKind::Changed, Some(0)) => HostKeyAnswer::Once,
            _ => HostKeyAnswer::Reject,
        }
    }

    async fn certificate(&self, host: &str, fingerprint: &str, reason: &str) -> CertAnswer {
        let message = format!("The TLS certificate of {host} isn't trusted: {reason}");
        let detail = format!("SHA-256 fingerprint:\n{fingerprint}");
        match self
            .choose(
                Level::Warning,
                message,
                detail,
                &["Trust and Pin", "Trust Once", "Cancel"],
            )
            .await
        {
            Some(0) => CertAnswer::Pin,
            Some(1) => CertAnswer::Once,
            _ => CertAnswer::Reject,
        }
    }

    async fn keyboard_interactive(
        &self,
        name: &str,
        instructions: &str,
        prompts: &[(String, bool)],
    ) -> Option<Vec<String>> {
        let mut answers = Vec::with_capacity(prompts.len());
        for (prompt, _echo) in prompts {
            let label = if instructions.is_empty() {
                prompt.clone()
            } else {
                format!("{instructions}\n{prompt}")
            };
            let answer = self
                .secret(&SecretRequest {
                    kind: SecretKind::Password,
                    server_name: name.to_string(),
                    target: label,
                    error: None,
                })
                .await?;
            answers.push(answer.value);
        }
        Some(answers)
    }

    async fn conflict(&self, question: &ConflictQuestion, allow_compare: bool) -> ConflictDecision {
        // PhpStorm's "Upload to <server>" question (WDBundle overwrite.remote.dialog.*);
        // VEGA compares instead of merging.
        let message = format!("Upload to {}", question.server_name);
        let detail = format!(
            "File '{}' was changed on '{}' server.",
            question.remote_path, question.server_name
        );
        let answers: &[&str] = if allow_compare {
            &["Overwrite", "Compare", "Skip this file", "Cancel"]
        } else {
            &["Overwrite", "Skip this file", "Cancel"]
        };
        let choice = self.choose(Level::Warning, message, detail, answers).await;
        match (choice, allow_compare) {
            (Some(0), _) => ConflictDecision::Overwrite,
            (Some(1), true) => ConflictDecision::Compare,
            (Some(1), false) | (Some(2), true) => ConflictDecision::Skip,
            _ => ConflictDecision::Cancel,
        }
    }

    async fn confirm(&self, title: &str, message: &str, ok_label: &str) -> bool {
        // PhpStorm answers its Yes questions with No, not Cancel.
        let cancel = if ok_label == "Yes" { "No" } else { "Cancel" };
        self.choose(
            Level::Warning,
            title.to_string(),
            message.to_string(),
            &[ok_label, cancel],
        )
        .await
            == Some(0)
    }

    async fn show_diff(&self, left: &Path, right: &Path, _title: &str) {
        let (reply, response) = oneshot::channel();
        let sent = self.requests.unbounded_send(Request::Diff {
            old: left.to_path_buf(),
            new: right.to_path_buf(),
            reply,
        });
        if sent.is_ok() {
            response.await.ok();
        }
    }

    fn notify(&self, level: Level, message: &str) {
        self.requests
            .unbounded_send(Request::Notify {
                level,
                message: message.to_string(),
            })
            .ok();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deployment::prompt::SecretKind;
    use futures::StreamExt as _;

    fn request(error: Option<&str>) -> SecretRequest {
        SecretRequest {
            kind: SecretKind::Password,
            server_name: "Live".into(),
            target: "deploy@example.com".into(),
            error: error.map(str::to_string),
        }
    }

    #[test]
    fn simultaneous_password_questions_are_asked_once() {
        let (prompter, mut requests) = WindowPrompter::new();
        let answer = SecretAnswer {
            value: "pass".into(),
            save: true,
        };
        let answerer = {
            let answer = answer.clone();
            async move {
                let mut asked = 0;
                while let Some(request) = requests.next().await {
                    if let Request::Secret { reply, .. } = request {
                        asked += 1;
                        reply.send(Some(answer.clone())).ok();
                    }
                    if asked == 2 {
                        break;
                    }
                }
                asked
            }
        };
        let first = request(None);
        let rejected = request(Some("Login incorrect"));
        let askers = async {
            let (a, b) = futures::join!(prompter.secret(&first), prompter.secret(&first));
            // A rejected answer is asked for again.
            let c = prompter.secret(&rejected).await;
            drop(prompter);
            (a, b, c)
        };
        let ((a, b, c), asked) =
            futures::executor::block_on(futures::future::join(askers, answerer));
        assert_eq!(a.as_ref(), Some(&answer));
        assert_eq!(b.as_ref(), Some(&answer));
        assert_eq!(c.as_ref(), Some(&answer));
        assert_eq!(asked, 2);
    }
}
