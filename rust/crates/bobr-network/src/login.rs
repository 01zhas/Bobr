//! The logins of JSch and SSHJ in DBeaver: password, key, agent and keyboard-interactive.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use bobr_core::credentials::Secret;
use russh::client::{AuthResult, Handle, KeyboardInteractiveAuthResponse};
use russh::keys::{self, HashAlg, PrivateKey, PrivateKeyWithHashAlg};
use russh::{MethodKind, MethodSet};

use crate::hostkeys::{HostKey, step};
use crate::ssh::{Auth, Failure, Prompt, Prompter, Server};

/// A server that keeps asking is not answered for ever.
const MAX_ROUNDS: usize = 10;

struct Login<'a> {
    session: &'a mut Handle<HostKey>,
    server: &'a Server,
    prompter: Option<&'a Arc<dyn Prompter>>,
    limit: Duration,
}

pub(crate) async fn login(
    session: &mut Handle<HostKey>,
    server: &Server,
    prompter: Option<&Arc<dyn Prompter>>,
    limit: Duration,
) -> Result<(), Failure> {
    let mut login = Login {
        session,
        server,
        prompter,
        limit,
    };
    let user = server.user.clone();
    let result = match &server.auth {
        Auth::Password(password) => {
            let sent = login.session.authenticate_password(user, password.expose());
            step(limit, sent).await?
        }
        // Only asks the server which methods it has.
        Auth::Ask => step(limit, login.session.authenticate_none(user)).await?,
        Auth::Key { path, passphrase } => {
            let text = std::fs::read_to_string(path).map_err(|_| Failure::KeyFile)?;
            let key = login.decode(&text, passphrase.as_ref()).await?;
            return login.with_key(key).await;
        }
        Auth::KeyData { data, passphrase } => {
            // As DBeaver: indented lines of a pasted key are not an error.
            let lines: Vec<&str> = data.expose().split('\n').map(str::trim).collect();
            let key = login.decode(&lines.join("\n"), passphrase.as_ref()).await?;
            return login.with_key(key).await;
        }
        Auth::Agent { socket } => return login.agent(socket.as_deref()).await,
    }
    .map_err(|_| Failure::Protocol)?;
    login.finish(result).await
}

impl Login<'_> {
    /// Asks for the passphrase when the key is encrypted and none is saved.
    async fn decode(
        &mut self,
        text: &str,
        passphrase: Option<&Secret>,
    ) -> Result<PrivateKey, Failure> {
        let decode = |passphrase: Option<&Secret>| {
            keys::decode_secret_key(text, passphrase.map(Secret::expose))
        };
        match decode(passphrase) {
            Ok(key) => Ok(key),
            Err(_) if passphrase.is_none() && self.prompter.is_some() && encrypted(text) => {
                let prompt = Prompt {
                    text: "Passphrase:".into(),
                    echo: false,
                };
                let answer = self.ask("", vec![prompt]).await?.pop();
                decode(answer.as_ref()).map_err(|_| Failure::KeyFile)
            }
            Err(_) => Err(Failure::KeyFile),
        }
    }

    async fn with_key(&mut self, key: PrivateKey) -> Result<(), Failure> {
        let hash = self.rsa_hash().await?;
        let key = PrivateKeyWithHashAlg::new(Arc::new(key), hash);
        let sent = self
            .session
            .authenticate_publickey(self.server.user.clone(), key);
        let result = step(self.limit, sent)
            .await?
            .map_err(|_| Failure::Protocol)?;
        self.finish(result).await
    }

    /// RSA keys sign with SHA-2 when the server knows it; other keys ignore this.
    async fn rsa_hash(&mut self) -> Result<Option<HashAlg>, Failure> {
        let hash = step(self.limit, self.session.best_supported_rsa_hash())
            .await?
            .map_err(|_| Failure::Protocol)?;
        Ok(hash.unwrap_or(Some(HashAlg::Sha256)))
    }

    /// What comes after the first method: a second factor, or the questions of PAM.
    async fn finish(&mut self, result: AuthResult) -> Result<(), Failure> {
        let AuthResult::Failure {
            remaining_methods,
            partial_success,
        } = result
        else {
            return Ok(());
        };
        let wants_password = partial_success || matches!(self.server.auth, Auth::Ask);
        if remaining_methods.contains(&MethodKind::KeyboardInteractive) {
            return self.interactive(partial_success).await;
        }
        if wants_password && offers_password(&remaining_methods) {
            return self.ask_password().await;
        }
        Err(Failure::AuthRejected)
    }

    async fn ask_password(&mut self) -> Result<(), Failure> {
        let prompt = Prompt {
            text: "Password:".into(),
            echo: false,
        };
        let mut answers = self.ask("", vec![prompt]).await?;
        let password = answers.pop().ok_or(Failure::AuthRejected)?;
        let sent = self
            .session
            .authenticate_password(self.server.user.clone(), password.expose());
        let result = step(self.limit, sent)
            .await?
            .map_err(|_| Failure::Protocol)?;
        if result.success() {
            Ok(())
        } else {
            Err(Failure::AuthRejected)
        }
    }

    async fn interactive(&mut self, mut partial: bool) -> Result<(), Failure> {
        // The saved password answers one hidden question, and only as the first factor: the
        // next factor is a code. A passphrase of a key is never sent.
        let mut saved = match &self.server.auth {
            Auth::Password(password) if !partial => Some(password.clone()),
            _ => None,
        };
        let start = self
            .session
            .authenticate_keyboard_interactive_start(self.server.user.clone(), None);
        let mut response = step(self.limit, start)
            .await?
            .map_err(|_| Failure::Protocol)?;
        for _ in 0..MAX_ROUNDS {
            let (instructions, prompts) = match response {
                KeyboardInteractiveAuthResponse::Success => return Ok(()),
                KeyboardInteractiveAuthResponse::Failure {
                    remaining_methods,
                    partial_success,
                } => {
                    partial |= partial_success;
                    return if partial && offers_password(&remaining_methods) {
                        self.ask_password().await
                    } else {
                        Err(Failure::AuthRejected)
                    };
                }
                KeyboardInteractiveAuthResponse::InfoRequest {
                    instructions,
                    prompts,
                    ..
                } => (instructions, prompts),
            };
            let answers = match (prompts.as_slice(), saved.take()) {
                ([], unused) => {
                    saved = unused;
                    Vec::new()
                }
                ([one], Some(password)) if !one.echo => vec![password],
                _ => {
                    let prompts = prompts
                        .into_iter()
                        .map(|p| Prompt {
                            text: p.prompt,
                            echo: p.echo,
                        })
                        .collect();
                    self.ask(&instructions, prompts).await?
                }
            };
            let answers = answers.iter().map(|a| a.expose().to_owned()).collect();
            let respond = self
                .session
                .authenticate_keyboard_interactive_respond(answers);
            response = step(self.limit, respond)
                .await?
                .map_err(|_| Failure::Protocol)?;
        }
        Err(Failure::AuthRejected)
    }

    /// Waits for the user, without a time limit. The prompter gets its own thread, so that the
    /// connection stays alive and a cancel is heard.
    async fn ask(
        &mut self,
        instructions: &str,
        prompts: Vec<Prompt>,
    ) -> Result<Vec<Secret>, Failure> {
        let prompter = self.prompter.ok_or(Failure::AuthRejected)?.clone();
        let server = format!(
            "{}@{}:{}",
            self.server.user, self.server.host, self.server.port
        );
        let instructions = instructions.to_owned();
        let (answered, answers) = tokio::sync::oneshot::channel();
        std::thread::spawn(move || {
            let _ = answered.send(prompter.answer(&server, &instructions, &prompts));
        });
        answers.await.ok().flatten().ok_or(Failure::Cancelled)
    }

    #[cfg(unix)]
    async fn agent(&mut self, socket: Option<&Path>) -> Result<(), Failure> {
        use russh::keys::agent::client::AgentClient;

        let mut agent = match socket {
            Some(path) => AgentClient::connect_uds(path).await,
            None => AgentClient::connect_env().await,
        }
        .map_err(|_| Failure::Agent)?;
        let identities = agent
            .request_identities()
            .await
            .map_err(|_| Failure::Agent)?;
        let mut last = None;
        for identity in identities {
            let hash = self.rsa_hash().await?;
            let key = identity.public_key().into_owned();
            let user = self.server.user.clone();
            let sent = self
                .session
                .authenticate_publickey_with(user, key, hash, &mut agent);
            let result = step(self.limit, sent).await?.map_err(|_| Failure::Agent)?;
            let done = !matches!(
                result,
                AuthResult::Failure {
                    partial_success: false,
                    ..
                }
            );
            last = Some(result);
            if done {
                break;
            }
        }
        match last {
            Some(result) => self.finish(result).await,
            None => Err(Failure::AuthRejected),
        }
    }

    #[cfg(not(unix))]
    async fn agent(&mut self, _: Option<&Path>) -> Result<(), Failure> {
        Err(Failure::Agent)
    }
}

/// The formats that hide their key behind a passphrase.
fn encrypted(key: &str) -> bool {
    if key.contains("ENCRYPTED") {
        return true;
    }
    if key.trim_start().starts_with("PuTTY-User-Key-File-") {
        return !key.contains("Encryption: none");
    }
    PrivateKey::from_openssh(key).is_ok_and(|k| k.is_encrypted())
}

fn offers_password(methods: &MethodSet) -> bool {
    methods.contains(&MethodKind::Password)
}
