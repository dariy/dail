//! `LiveBackend`: the real world — local store, OS keyring and IMAP/SMTP servers.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use app_core::{
    AccountId, AppState, Effect, Event, ImapLogin, MessageId, OutgoingMessage, Secret, SecretRef,
    SentCopy, SmtpLogin, UidFlags,
};
use app_io::Store;
use app_io::compose::Bcc;
use app_io::fulltext::FullText;
use parking_lot::Mutex;

use crate::backend::{Backend, BoxFuture};
use crate::clock::{Clock, SystemClock};
use crate::error::SyncError;
use crate::fulltext::IndexQueue;
use crate::imap::{self, ImapConnector, ImapSession};
use crate::outgoing;
use crate::secrets::SecretStore;
use crate::settings;
use crate::smtp::{self, NetSmtp, SmtpSender, Submission};
use crate::tls;
use crate::verify::AccountVerifier;

/// Limit for one IMAP operation on an open session.
const OP_TIMEOUT: Duration = Duration::from_secs(120);
/// Bodies written more recently than this survive a compaction even if no message refers to
/// them yet.
const COMPACT_GRACE: Duration = Duration::from_secs(60 * 60);
/// A cached session used more recently than this (ms) is trusted for `FetchBody` without a
/// `NOOP` first (FLOW-12).
const FRESH_MS: i64 = 30_000;

/// An open IMAP session, kept for the next effect of the same account.
struct CachedSession {
    login: ImapLogin,
    session: ImapSession,
    /// Whether QRESYNC is enabled on it ([`imap::enable_qresync`]).
    qresync: bool,
    /// When the last effect on it succeeded ([`Clock`] ms).
    used_ms: i64,
    /// The mailbox `FetchBody`'s own `EXAMINE` left open. Any other effect clears it before
    /// it runs, since it may select, close or expunge another mailbox (FLOW-12).
    examined: Option<imap::Examined>,
}

/// Production backend: local store, OS keyring and IMAP/SMTP servers. Keeps one IMAP session
/// per account open between effects.
pub struct LiveBackend {
    store: Arc<dyn Store>,
    secrets: Arc<dyn SecretStore>,
    verifier: Arc<dyn AccountVerifier>,
    imap: Arc<dyn ImapConnector>,
    smtp: Arc<dyn SmtpSender>,
    sessions: Mutex<HashMap<AccountId, CachedSession>>,
    /// Connections that IDLE on an INBOX (`WatchMailbox`), one per account, kept between
    /// watches.
    watchers: Mutex<HashMap<AccountId, CachedSession>>,
    idle_timeout: Duration,
    /// The full-text index of downloaded bodies (ADR 0005) and its thread, if the profile has
    /// one.
    fulltext: Option<Arc<IndexQueue>>,
    /// Where updates of dail are downloaded (the profile's `updates/`); none: no downloads.
    updates_dir: Option<std::path::PathBuf>,
    /// The crash-loop breaker around body parsing (STORE-7), if the profile has one.
    breaker: Option<Arc<app_io::breaker::Breaker>>,
    /// Where `edit_draft` writes the attachments of server drafts (MISC-44d); none: a server
    /// draft with attachments can't be edited.
    draft_files_dir: Option<std::path::PathBuf>,
    /// The dail server this profile runs (`dail serve`, ADR 0017); none: pairing codes and
    /// revocations fail.
    serve: Option<Arc<crate::serve::ServeHub>>,
    /// When a cached session was last used (FLOW-12).
    clock: Arc<dyn Clock>,
}

impl LiveBackend {
    /// A backend over the given store, credential store, verifier and IMAP connector
    /// (`ProfileStore`, `KeyringSecrets`, `NetVerifier` and `NetImap` in production). Mail is
    /// submitted with [`NetSmtp`] unless [`LiveBackend::with_smtp`] says otherwise.
    pub fn new(
        store: Arc<dyn Store>,
        secrets: Arc<dyn SecretStore>,
        verifier: Arc<dyn AccountVerifier>,
        imap: Arc<dyn ImapConnector>,
    ) -> Self {
        Self {
            store,
            secrets,
            verifier,
            imap,
            smtp: Arc::new(NetSmtp::default()),
            sessions: Mutex::new(HashMap::new()),
            watchers: Mutex::new(HashMap::new()),
            idle_timeout: imap::IDLE_TIMEOUT,
            fulltext: None,
            breaker: None,
            updates_dir: None,
            draft_files_dir: None,
            serve: None,
            clock: Arc::new(SystemClock),
        }
    }

    /// Reads the time a cached session was last used from `clock` instead of the system's
    /// (tests).
    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// Runs the dail server's effects (`OpenPairing`, `RevokeDevice`, `SetDeviceAccounts`) on
    /// `hub` (ADR 0017).
    #[must_use]
    pub fn with_serve(mut self, hub: Arc<crate::serve::ServeHub>) -> Self {
        self.serve = Some(hub);
        self
    }

    /// Downloads updates of dail into `dir` (`ProfileDirs::updates_dir`, ADR 0011).
    #[must_use]
    pub fn with_updates_dir(mut self, dir: std::path::PathBuf) -> Self {
        self.updates_dir = Some(dir);
        self
    }

    /// Writes the attachments of server drafts opened with `edit_draft` into `dir`
    /// (`ProfileDirs::draft_files_dir`, MISC-44d).
    #[must_use]
    pub fn with_draft_files_dir(mut self, dir: std::path::PathBuf) -> Self {
        self.draft_files_dir = Some(dir);
        self
    }

    /// Marks each body before it is parsed, and refuses the bodies a dead process was parsing
    /// (STORE-7).
    #[must_use]
    pub fn with_breaker(mut self, breaker: Arc<app_io::breaker::Breaker>) -> Self {
        self.breaker = Some(breaker);
        self
    }

    /// Keeps `index` up to date with the bodies it stores, from a thread of its own
    /// ([`IndexQueue`]), and searches it for `SearchIndex`.
    #[must_use]
    pub fn with_fulltext(mut self, index: Arc<FullText>) -> Self {
        self.fulltext = Some(Arc::new(IndexQueue::start(index)));
        self
    }

    /// The full-text index's queue, if the backend has an index.
    pub fn index_queue(&self) -> Option<&IndexQueue> {
        self.fulltext.as_deref()
    }

    /// Ends each IDLE after `timeout` instead of [`imap::IDLE_TIMEOUT`] (tests).
    #[must_use]
    pub fn with_idle_timeout(mut self, timeout: Duration) -> Self {
        self.idle_timeout = timeout;
        self
    }

    /// `WatchMailbox`: one IDLE on the account's watch connection (reused between watches; a
    /// reused one that fails is replaced once).
    async fn watch(
        &self,
        account: AccountId,
        mailbox: app_core::MailboxId,
        path: &str,
        login: &ImapLogin,
    ) -> Event {
        let failed = |error: String, unsupported: bool| Event::WatchFailed {
            account,
            mailbox,
            error,
            unsupported,
        };
        let cached = self
            .watchers
            .lock()
            .remove(&account)
            .filter(|cached| cached.login == *login);
        let mut reused = cached.is_some();
        let mut session = match cached {
            Some(cached) => cached.session,
            None => match self.open_imap(login).await {
                Ok(session) => session,
                Err(error) => return failed(error, false),
            },
        };
        loop {
            match imap::idle_once(session, path, self.idle_timeout).await {
                Ok((session, changed)) => {
                    self.watchers.lock().insert(
                        account,
                        CachedSession {
                            login: login.clone(),
                            session,
                            qresync: false,
                            used_ms: self.clock.now_ms(),
                            examined: None,
                        },
                    );
                    return Event::MailboxWatched {
                        account,
                        mailbox,
                        changed,
                    };
                }
                Err(imap::IdleError::Unsupported) => {
                    return failed("the server does not support IDLE".to_owned(), true);
                }
                Err(imap::IdleError::Failed(error)) if !reused => return failed(error, false),
                Err(imap::IdleError::Failed(error)) => {
                    tracing::debug!(%error, "IDLE failed on a reused connection; reconnecting");
                    reused = false;
                    session = match self.open_imap(login).await {
                        Ok(session) => session,
                        Err(error) => return failed(error, false),
                    };
                }
            }
        }
    }

    /// Uses `smtp` to submit mail (tests use a fake).
    #[must_use]
    pub fn with_smtp(mut self, smtp: Arc<dyn SmtpSender>) -> Self {
        self.smtp = smtp;
        self
    }

    /// Renders and submits a message; on success stores the copy in `sent_copy` (if given).
    /// Returns whether it was sent and, if so, the Sent copy's error.
    async fn send_message(
        &self,
        account: AccountId,
        smtp: &SmtpLogin,
        message: &OutgoingMessage,
        sent_copy: Option<SentCopy>,
    ) -> Result<Option<String>, String> {
        let raw = self.render(message, Bcc::Hide).await?;
        let password = self.password(smtp.secret.clone()).await?;
        let recipients = smtp::recipients(message);
        self.smtp
            .send(
                smtp,
                &password,
                Submission {
                    from: &message.from.email,
                    recipients: &recipients,
                    raw: &raw,
                },
            )
            .await?;
        let Some(copy) = sent_copy else {
            return Ok(None);
        };
        let stored = match self.render(message, Bcc::Keep).await {
            Ok(raw) => {
                self.with_imap(account, &copy.imap, move |session| {
                    let (path, raw) = (copy.path.clone(), raw.clone());
                    Box::pin(
                        async move { imap::append_message(session, &path, "(\\Seen)", &raw).await },
                    )
                })
                .await
            }
            Err(error) => Err(error),
        };
        Ok(stored.err())
    }

    /// Stores a raw message as a blob; returns its ID and what one parse of it gives the engine,
    /// and queues the parse for the full-text index (FLOW-10).
    async fn store_blob(&self, message: MessageId, raw: Vec<u8>) -> Result<Stored, String> {
        let store = Arc::clone(&self.store);
        let fulltext = self.fulltext.clone();
        let breaker = self.breaker.clone();
        tokio::task::spawn_blocking(move || {
            let id = message.as_uuid().to_string();
            if breaker.as_ref().is_some_and(|b| b.is_poisoned(&id)) {
                return Err(app_io::breaker::POISONED_REASON.to_owned());
            }
            let blob = store.put_blob(&raw).map_err(|err| err.to_string())?;
            let mark = breaker.as_ref().map(|b| b.parsing(&id));
            let digest = app_io::mime::digest(&raw);
            drop(mark);
            if let Some(queue) = fulltext {
                queue.add(message, digest.parsed);
            }
            Ok(Stored {
                has_attachments: digest.has_attachments,
                snippet: digest.snippet,
                blob,
            })
        })
        .await
        .map_err(|err| format!("blob store task failed: {err}"))?
    }

    /// Writes the attachments of server draft `raw` for local draft `draft` (MISC-44d).
    async fn carry_attachments(
        &self,
        draft: app_core::DraftId,
        raw: &[u8],
    ) -> Result<Vec<app_core::draft::CarriedAttachment>, String> {
        match &self.draft_files_dir {
            Some(dir) => crate::draft_files::write(dir, draft, raw)
                .await
                .map_err(|err| err.to_string()),
            None if app_io::mime::draft_attachments(raw).is_empty() => Ok(Vec::new()),
            None => Err(crate::draft_files::DraftFilesError::NoFolder.to_string()),
        }
    }

    /// Renders an outgoing message with the quoted original from the blob store and the
    /// attached files from disk.
    async fn render(&self, message: &OutgoingMessage, bcc: Bcc) -> Result<Vec<u8>, String> {
        let original = match message.quote.as_ref().and_then(|q| q.blob.clone()) {
            Some(blob) => {
                let store = Arc::clone(&self.store);
                tokio::task::spawn_blocking(move || store.get_blob(&blob))
                    .await
                    .map_err(|err| format!("blob store task failed: {err}"))?
                    .map_err(|err| err.to_string())?
            }
            None => None,
        };
        let mut files = Vec::with_capacity(message.attachments.len());
        for attachment in &message.attachments {
            files.push(outgoing::read_file(&attachment.path).await);
        }
        outgoing::render(message, original.as_deref(), files, bcc)
    }

    /// Opens a new authenticated session for `login`.
    async fn open_imap(&self, login: &ImapLogin) -> Result<ImapSession, String> {
        let password = self.password(login.secret.clone()).await?;
        self.imap
            .connect(&login.server, &login.login, &password, &login.trusted)
            .await
    }

    /// Opens a new session for effects: [`LiveBackend::open_imap`], then QRESYNC if the server
    /// has it (only possible before the first `SELECT`). Returns whether QRESYNC is on.
    async fn open_shared(&self, login: &ImapLogin) -> Result<(ImapSession, bool), String> {
        let mut session = self.open_imap(login).await?;
        match tokio::time::timeout(OP_TIMEOUT, imap::enable_qresync(&mut session)).await {
            Ok(qresync) => Ok((session, qresync?)),
            Err(_) => Err(format!("IMAP {}: timed out", imap::address(&login.server))),
        }
    }

    /// Runs `op` on the account's cached session (or a new one). A failure on a reused session
    /// is retried once on a fresh connection, since servers drop idle connections. A session
    /// that saw an error is discarded.
    async fn with_imap<T, F>(
        &self,
        account: AccountId,
        login: &ImapLogin,
        op: F,
    ) -> Result<T, String>
    where
        F: for<'s> Fn(&'s mut ImapSession) -> BoxFuture<'s, Result<T, String>>,
    {
        self.with_session(account, login, |session, _| op(session))
            .await
    }

    /// [`LiveBackend::with_imap`], with whether QRESYNC is enabled on the session.
    async fn with_session<T, F>(
        &self,
        account: AccountId,
        login: &ImapLogin,
        op: F,
    ) -> Result<T, String>
    where
        F: for<'s> Fn(&'s mut ImapSession, bool) -> BoxFuture<'s, Result<T, String>>,
    {
        self.with_cached(account, login, false, |session, qresync, _| {
            op(session, qresync)
        })
        .await
    }

    /// The raw message `uid` of `path` ([`imap::fetch_body`]) on the account's session. Skips
    /// the `NOOP` on a session used within [`FRESH_MS`] and the `EXAMINE` of the mailbox the
    /// last `FetchBody` left open with the same UIDVALIDITY. A dead connection then fails the
    /// fetch, since an empty answer is an error, and is retried on a fresh one (FLOW-12).
    async fn fetch_body(
        &self,
        account: AccountId,
        login: &ImapLogin,
        path: &str,
        uid_validity: u32,
        uid: u32,
    ) -> Result<Vec<u8>, String> {
        self.with_cached(account, login, true, move |session, _, examined| {
            let path = path.to_owned();
            Box::pin(
                async move { imap::fetch_body(session, &path, uid_validity, uid, examined).await },
            )
        })
        .await
    }

    /// Runs `op` on the account's cached session or a new one, as [`LiveBackend::with_imap`]
    /// says. `body`: the op is `FetchBody`, which may skip the `NOOP` on a fresh session and
    /// keeps the session's [`imap::Examined`]; every other op starts with none.
    async fn with_cached<T, F>(
        &self,
        account: AccountId,
        login: &ImapLogin,
        body: bool,
        op: F,
    ) -> Result<T, String>
    where
        F: for<'s> Fn(
            &'s mut ImapSession,
            bool,
            &'s mut Option<imap::Examined>,
        ) -> BoxFuture<'s, Result<T, String>>,
    {
        let cached = self
            .sessions
            .lock()
            .remove(&account)
            .filter(|cached| cached.login == *login);
        let mut reused = false;
        let mut examined = None;
        let (mut session, mut qresync) = match cached {
            Some(cached)
                if body && self.clock.now_ms().saturating_sub(cached.used_ms) < FRESH_MS =>
            {
                reused = true;
                examined = cached.examined;
                (cached.session, cached.qresync)
            }
            // A cached session may have been dropped by the server meanwhile; a lost connection
            // can look like an empty response, so check it before use.
            Some(mut cached) => match cached.session.noop().await {
                Ok(()) => {
                    reused = true;
                    if body {
                        examined = cached.examined;
                    }
                    (cached.session, cached.qresync)
                }
                Err(err) => {
                    tracing::debug!(error = %err, "cached IMAP session is gone; reconnecting");
                    self.open_shared(login).await?
                }
            },
            None => self.open_shared(login).await?,
        };
        loop {
            let run = op(&mut session, qresync, &mut examined);
            let error = match tokio::time::timeout(OP_TIMEOUT, run).await {
                Ok(Ok(value)) => {
                    self.sessions.lock().insert(
                        account,
                        CachedSession {
                            login: login.clone(),
                            session,
                            qresync,
                            used_ms: self.clock.now_ms(),
                            examined,
                        },
                    );
                    return Ok(value);
                }
                Ok(Err(error)) => error,
                Err(_) => format!("IMAP {}: timed out", imap::address(&login.server)),
            };
            if !reused {
                return Err(error);
            }
            tracing::debug!(%error, "IMAP operation failed on a reused session; reconnecting");
            reused = false;
            examined = None;
            (session, qresync) = self.open_shared(login).await?;
        }
    }

    /// Runs a blocking credential-store call off the async workers.
    async fn with_secrets<T, F>(&self, call: F) -> Result<T, SyncError>
    where
        T: Send + 'static,
        F: FnOnce(&dyn SecretStore) -> Result<T, SyncError> + Send + 'static,
    {
        let secrets = Arc::clone(&self.secrets);
        tokio::task::spawn_blocking(move || call(secrets.as_ref()))
            .await
            .map_err(|err| SyncError::Keyring(format!("keyring task failed: {err}")))?
    }

    async fn password(&self, secret: SecretRef) -> Result<Secret, String> {
        let user = secret.user.clone();
        match self.with_secrets(move |store| store.get(&secret)).await {
            Ok(Some(password)) => Ok(password),
            Ok(None) => Err(format!("no password stored in the keyring for {user}")),
            Err(err) => Err(err.to_string()),
        }
    }

    async fn run(&self, effect: Effect) -> Result<Vec<Event>, SyncError> {
        match effect {
            Effect::PersistState { delta } => {
                if let (Some(queue), app_core::PersistDelta::Mail(mail)) = (&self.fulltext, &delta)
                {
                    queue.remove(&mail.removed_messages);
                }
                let store = Arc::clone(&self.store);
                tokio::task::spawn_blocking(move || store.apply(&delta))
                    .await
                    .map_err(|err| SyncError::Effect {
                        effect: "persist_state",
                        reason: err.to_string(),
                    })??;
                Ok(vec![Event::Persisted {}])
            }
            Effect::StoreSecret {
                account,
                secret,
                value,
            } => {
                self.with_secrets(move |store| store.set(&secret, &value))
                    .await?;
                Ok(vec![Event::SecretStored { account }])
            }
            Effect::DeleteSecret { account, secret } => {
                self.with_secrets(move |store| store.delete(&secret))
                    .await?;
                Ok(vec![Event::SecretDeleted { account }])
            }
            Effect::VerifyAccount {
                account,
                login,
                imap,
                smtp,
                secret,
                trusted,
            } => {
                let result = match self.password(secret).await {
                    Ok(password) => {
                        self.verifier
                            .verify(&login, &password, &imap, &smtp, &trusted)
                            .await
                    }
                    Err(err) => Err(err),
                };
                Ok(vec![match result {
                    Ok(()) => Event::AccountVerified { account },
                    Err(error) => Event::AccountVerifyFailed { account, error },
                }])
            }
            Effect::ListMailboxes { account, imap } => {
                let listed = self
                    .with_imap(account, &imap, |session| {
                        Box::pin(imap::list_mailboxes(session))
                    })
                    .await;
                Ok(vec![match listed {
                    Ok(mailboxes) => Event::MailboxesListed { account, mailboxes },
                    Err(error) => Event::SyncFailed {
                        account,
                        mailbox: None,
                        error,
                    },
                }])
            }
            Effect::FetchEnvelopes {
                account,
                mailbox,
                path,
                imap,
                uid_validity,
                since_uid,
                limit,
                class: _,
            } => {
                let fetched = self
                    .with_imap(account, &imap, move |session| {
                        let path = path.clone();
                        Box::pin(async move {
                            imap::fetch_envelopes(session, &path, uid_validity, since_uid, limit)
                                .await
                        })
                    })
                    .await;
                Ok(vec![match fetched {
                    Ok(fetched) => Event::EnvelopesFetched {
                        account,
                        mailbox,
                        uid_validity: fetched.uid_validity,
                        uid_next: fetched.uid_next,
                        total: fetched.total,
                        unread: fetched.unread,
                        envelopes: fetched.envelopes,
                    },
                    Err(error) => Event::SyncFailed {
                        account,
                        mailbox: Some(mailbox),
                        error,
                    },
                }])
            }
            Effect::ResyncFlags {
                account,
                mailbox,
                path,
                imap,
                uid_validity: _,
                from_uid,
                to_uid,
                changed_since,
            } => {
                let fetched = self
                    .with_session(account, &imap, move |session, qresync| {
                        let path = path.clone();
                        Box::pin(async move {
                            imap::fetch_flags(
                                session,
                                &path,
                                from_uid,
                                to_uid,
                                changed_since,
                                qresync,
                            )
                            .await
                        })
                    })
                    .await;
                Ok(vec![match fetched {
                    Ok(resynced) => Event::FlagsChanged {
                        account,
                        mailbox,
                        uid_validity: resynced.uid_validity,
                        from_uid,
                        to_uid,
                        flags: resynced
                            .flags
                            .into_iter()
                            .map(|(uid, flags)| UidFlags {
                                uid,
                                flags: app_io::mime::parse_flags(flags.iter().map(String::as_str)),
                            })
                            .collect(),
                        existing: resynced.existing,
                        vanished: resynced.vanished,
                        highest_modseq: resynced.highest_modseq,
                    },
                    Err(error) => Event::SyncFailed {
                        account,
                        mailbox: Some(mailbox),
                        error,
                    },
                }])
            }
            Effect::SearchMailbox {
                account,
                mailbox,
                path,
                imap,
                search,
                started_ms,
                mailboxes,
                query,
                gmail_raw,
                limit,
            } => {
                let arguments = crate::search::search_arguments(&query, gmail_raw);
                let found = self
                    .with_imap(account, &imap, move |session| {
                        let (path, arguments) = (path.clone(), arguments.clone());
                        Box::pin(async move {
                            imap::search_mailbox(session, &path, &arguments, limit).await
                        })
                    })
                    .await;
                Ok(vec![match found {
                    Ok((uid_validity, envelopes)) => Event::SearchResults {
                        account,
                        mailbox,
                        uid_validity,
                        search,
                        started_ms,
                        mailboxes,
                        envelopes,
                    },
                    Err(error) => Event::SearchFailed {
                        account,
                        mailbox,
                        search,
                        started_ms,
                        mailboxes,
                        error,
                    },
                }])
            }
            Effect::FetchBody {
                account,
                message,
                path,
                imap,
                uid_validity,
                uid,
                class: _,
            } => {
                let raw = self
                    .fetch_body(account, &imap, &path, uid_validity, uid)
                    .await;
                let stored = match raw {
                    Ok(raw) => self.store_blob(message, raw).await,
                    Err(error) => Err(error),
                };
                Ok(vec![match stored {
                    Ok(Stored {
                        blob,
                        has_attachments,
                        snippet,
                    }) => Event::BodyFetched {
                        message,
                        blob,
                        has_attachments,
                        snippet,
                    },
                    Err(error) => Event::BodyFetchFailed { message, error },
                }])
            }
            Effect::RunRemoteOp {
                op,
                account,
                imap,
                steps,
            } => {
                let done = self
                    .with_imap(account, &imap, move |session| {
                        let steps = steps.clone();
                        Box::pin(async move { imap::run_steps(session, &steps).await })
                    })
                    .await;
                Ok(match done {
                    Ok(Ok(refused)) => refused
                        .into_iter()
                        .map(|path| Event::KeywordsRefused { account, path })
                        .chain([Event::RemoteOpSucceeded { op }])
                        .collect(),
                    Ok(Err(error)) => vec![Event::RemoteOpFailed {
                        op,
                        error,
                        permanent: true,
                    }],
                    Err(error) => vec![Event::RemoteOpFailed {
                        op,
                        error,
                        permanent: false,
                    }],
                })
            }
            Effect::SaveDraft {
                draft,
                account,
                imap,
                path,
                revision,
                message,
            } => {
                let saved = match self.render(&message, Bcc::Keep).await {
                    Ok(raw) => {
                        let id = message.message_id.clone();
                        self.with_imap(account, &imap, move |session| {
                            let (path, id, raw) = (path.clone(), id.clone(), raw.clone());
                            Box::pin(
                                async move { imap::save_draft(session, &path, &id, &raw).await },
                            )
                        })
                        .await
                    }
                    Err(error) => Err(error),
                };
                Ok(vec![match saved {
                    Ok(()) => Event::DraftSaved { draft, revision },
                    Err(error) => Event::DraftSaveFailed { draft, error },
                }])
            }
            Effect::DeleteDraft {
                draft,
                account,
                imap,
                path,
                message_id,
            } => {
                let deleted = self
                    .with_imap(account, &imap, move |session| {
                        let (path, id) = (path.clone(), message_id.clone());
                        Box::pin(async move { imap::delete_draft(session, &path, &id).await })
                    })
                    .await;
                Ok(vec![match deleted {
                    Ok(()) => Event::DraftDeleted { draft },
                    Err(error) => Event::DraftDeleteFailed {
                        account,
                        draft,
                        error,
                    },
                }])
            }
            Effect::WatchMailbox {
                account,
                mailbox,
                path,
                imap,
            } => Ok(vec![self.watch(account, mailbox, &path, &imap).await]),
            Effect::ManageFolder {
                account,
                imap,
                action,
            } => {
                let wanted = action.clone();
                let done = self
                    .with_imap(account, &imap, move |session| {
                        let action = wanted.clone();
                        Box::pin(async move { imap::manage_folder(session, &action).await })
                    })
                    .await;
                Ok(vec![match done {
                    Ok(()) => Event::FolderManaged { account, action },
                    Err(error) => Event::FolderFailed {
                        account,
                        action,
                        error,
                    },
                }])
            }
            Effect::ReadSettingsBlob {
                account,
                imap,
                path,
                known,
            } => {
                let read = self
                    .with_imap(account, &imap, move |session| {
                        let path = path.clone();
                        Box::pin(async move { settings::read(session, &path, known).await })
                    })
                    .await;
                Ok(vec![match read {
                    Ok((copy, document)) => Event::SettingsRead {
                        account,
                        copy,
                        document,
                    },
                    Err(error) => Event::SettingsFailed {
                        account,
                        write: false,
                        error,
                    },
                }])
            }
            Effect::WriteSettingsBlob {
                account,
                imap,
                path,
                document,
                date_ms,
            } => {
                let written = match app_io::settings_blob::render(&document, date_ms) {
                    Ok(raw) => {
                        self.with_imap(account, &imap, move |session| {
                            let (path, raw) = (path.clone(), raw.clone());
                            Box::pin(async move { settings::write(session, &path, &raw).await })
                        })
                        .await
                    }
                    Err(err) => Err(err.to_string()),
                };
                Ok(vec![match written {
                    Ok(()) => Event::SettingsWritten { account },
                    Err(error) => Event::SettingsFailed {
                        account,
                        write: true,
                        error,
                    },
                }])
            }
            Effect::SearchIndex {
                search,
                words,
                limit,
            } => {
                let Some(queue) = self.fulltext.clone() else {
                    return Ok(vec![Event::IndexSearched {
                        search,
                        hits: Vec::new(),
                    }]);
                };
                let limit = usize::try_from(limit).unwrap_or(usize::MAX);
                // The bodies fetched before the search are in the index first.
                let found = tokio::task::spawn_blocking(move || {
                    queue.settle();
                    queue.index().search(&words, limit)
                })
                .await;
                Ok(vec![match found {
                    Ok(Ok(hits)) => Event::IndexSearched { search, hits },
                    Ok(Err(err)) => Event::IndexSearchFailed {
                        search,
                        error: err.to_string(),
                    },
                    Err(err) => Event::IndexSearchFailed {
                        search,
                        error: err.to_string(),
                    },
                }])
            }
            Effect::CompactStore { keep } => {
                let store = Arc::clone(&self.store);
                let compacted = tokio::task::spawn_blocking(move || {
                    let keep: std::collections::BTreeSet<String> = keep.into_iter().collect();
                    // A body written in the last hour may not have reached the engine yet.
                    let before = std::time::SystemTime::now()
                        .checked_sub(COMPACT_GRACE)
                        .unwrap_or(std::time::UNIX_EPOCH);
                    store.compact(&keep, before)
                })
                .await;
                Ok(vec![match compacted {
                    Ok(Ok(done)) => Event::StoreCompacted {
                        removed_blobs: done.removed_blobs,
                        freed_bytes: done.freed_bytes,
                    },
                    Ok(Err(err)) => Event::CompactFailed {
                        error: err.to_string(),
                    },
                    Err(err) => Event::CompactFailed {
                        error: err.to_string(),
                    },
                }])
            }
            Effect::FetchOlder {
                account,
                mailbox,
                path,
                imap,
                uid_validity,
                before_uid,
                limit,
            } => {
                let older = self
                    .with_imap(account, &imap, move |session| {
                        let path = path.clone();
                        Box::pin(async move {
                            imap::fetch_older(session, &path, uid_validity, before_uid, limit).await
                        })
                    })
                    .await;
                Ok(vec![match older {
                    Ok((uid_validity, envelopes, complete)) => Event::OlderFetched {
                        account,
                        mailbox,
                        uid_validity,
                        envelopes,
                        complete,
                    },
                    Err(error) => Event::BackfillFailed {
                        account,
                        mailbox,
                        error,
                    },
                }])
            }
            Effect::SaveAttachments {
                message,
                blob,
                parts,
                dir,
            } => {
                let raw = self.get_blob(&blob).await?;
                Ok(vec![
                    crate::saves::save_attachments(message, raw, &parts, &dir).await,
                ])
            }
            Effect::DiscoverServers { email, domain } => Ok(vec![match tls::client_config() {
                Ok(config) => crate::autoconfig::discover(&config, email, &domain).await,
                Err(err) => Event::DiscoveryFailed {
                    email,
                    error: err.to_string(),
                },
            }]),
            Effect::ReadDraft {
                draft,
                message,
                blob,
            } => Ok(vec![match self.get_blob(&blob).await {
                Ok(Some(raw)) => match self.carry_attachments(draft, &raw).await {
                    Ok(attachments) => {
                        let (body, bcc) = app_io::mime::draft_text(&raw);
                        Event::DraftRead {
                            draft,
                            message,
                            body,
                            bcc,
                            attachments,
                        }
                    }
                    Err(error) => Event::DraftReadFailed {
                        draft,
                        message,
                        error,
                    },
                },
                Ok(None) => Event::DraftReadFailed {
                    draft,
                    message,
                    error: "the message is not in the local store any more".to_owned(),
                },
                Err(err) => Event::DraftReadFailed {
                    draft,
                    message,
                    error: err.to_string(),
                },
            }]),
            Effect::InspectAttachment { draft, path } => {
                Ok(vec![match inspect_file(&path).await {
                    Ok(size) => Event::AttachmentInspected {
                        draft,
                        content_type: app_io::mime::content_type_for(app_core::draft::file_name(
                            &path,
                        ))
                        .to_owned(),
                        path,
                        size,
                    },
                    Err(error) => Event::AttachmentFailed { draft, path, error },
                }])
            }
            Effect::SmtpSend {
                draft,
                account,
                smtp,
                message,
                sent_copy,
            } => Ok(vec![
                match self.send_message(account, &smtp, &message, sent_copy).await {
                    Ok(sent_copy_error) => Event::MessageSent {
                        draft,
                        sent_copy_error,
                    },
                    Err(error) => Event::SendFailed { draft, error },
                },
            ]),
            Effect::CheckForUpdates { running } => Ok(vec![match tls::client_config() {
                Ok(config) => {
                    let https = crate::https::Https::new(config, env!("CARGO_PKG_VERSION"));
                    crate::https::check(&https, &running).await
                }
                Err(err) => Event::UpdateFailed {
                    reason: err.to_string(),
                },
            }]),
            Effect::DownloadUpdate { version, artifact } => {
                let Some(dir) = self.updates_dir.clone() else {
                    return Ok(vec![Event::UpdateFailed {
                        reason: "this build does not download updates".to_owned(),
                    }]);
                };
                Ok(vec![match tls::client_config() {
                    Ok(config) => {
                        let https = crate::https::Https::new(config, env!("CARGO_PKG_VERSION"));
                        crate::https::download(&https, &dir, version, &artifact).await
                    }
                    Err(err) => Event::UpdateFailed {
                        reason: err.to_string(),
                    },
                }])
            }
            Effect::InstallUpdate {
                version,
                install,
                path,
            } => Ok(vec![crate::install::install(version, install, path).await]),
            // The dail server (ADR 0017): only a profile that runs `dail serve` has a hub.
            Effect::OpenPairing { .. }
            | Effect::RevokeDevice { .. }
            | Effect::SetDeviceAccounts { .. } => {
                let Some(hub) = self.serve.clone() else {
                    return Err(SyncError::Serve(
                        "this profile is not running `dail serve`".to_owned(),
                    ));
                };
                hub.execute(&effect).await.unwrap_or(Ok(Vec::new()))
            }
            // A device of a dail server (ADR 0017).
            Effect::ProbeServer { host, port } => {
                let fingerprint = crate::remote::probe(&host, port).await?;
                Ok(vec![Event::ServerOffered {
                    host,
                    port,
                    fingerprint,
                }])
            }
            Effect::PairWithServer {
                host,
                port,
                fingerprint,
                code,
                secret,
            } => {
                let paired = crate::remote::pair(&host, port, &fingerprint, &code).await?;
                let token = paired.token;
                self.with_secrets(move |store| store.set(&secret, &token))
                    .await?;
                tracing::info!(device = %paired.device, "paired with the dail server");
                Ok(vec![Event::ServerPaired { fingerprint }])
            }
            Effect::DisconnectServer { secret } => {
                if let Some(secret) = secret {
                    self.with_secrets(move |store| store.delete(&secret))
                        .await?;
                }
                Ok(Vec::new())
            }
            // A lane handles it when queued (ADR 0018); run without a lane, it has nothing
            // to drop.
            Effect::DropPreloads { .. } => Ok(Vec::new()),
            Effect::ScheduleTick { .. } => Err(SyncError::Unsupported {
                backend: self.name(),
                effect: effect.name(),
            }),
        }
    }
}

/// The size of a readable regular file.
async fn inspect_file(path: &str) -> Result<u64, String> {
    let meta = tokio::fs::metadata(path)
        .await
        .map_err(|err| format!("cannot read {path}: {err}"))?;
    if !meta.is_file() {
        return Err(format!("{path} is not a regular file"));
    }
    // Opening checks that the file is readable now; it is read again when the draft is rendered.
    tokio::fs::File::open(path)
        .await
        .map_err(|err| format!("cannot read {path}: {err}"))?;
    Ok(meta.len())
}

impl Backend for LiveBackend {
    fn name(&self) -> &'static str {
        "live"
    }

    fn load_state(&self) -> BoxFuture<'_, Result<Option<AppState>, SyncError>> {
        Box::pin(async move {
            let state = self.store.load_snapshot()?;
            if let (Some(queue), Some(state)) = (&self.fulltext, &state) {
                crate::fulltext::index_missing(
                    Arc::clone(queue.index()),
                    Arc::clone(&self.store),
                    state,
                );
            }
            Ok(state)
        })
    }

    fn execute(&self, effect: Effect) -> BoxFuture<'_, Result<Vec<Event>, SyncError>> {
        Box::pin(async move {
            let result = self.run(effect).await;
            // Certificates the servers offered on the way (ADR 0016), reported even when the
            // effect failed.
            let offers = crate::trust::take_offers();
            if offers.is_empty() {
                return result;
            }
            result.map(|mut events| {
                events.extend(offers);
                events
            })
        })
    }

    fn put_blob(&self, bytes: Vec<u8>) -> BoxFuture<'_, Result<Option<String>, SyncError>> {
        let store = Arc::clone(&self.store);
        Box::pin(async move {
            tokio::task::spawn_blocking(move || store.put_blob(&bytes))
                .await
                .map_err(|err| SyncError::Effect {
                    effect: "put_blob",
                    reason: err.to_string(),
                })?
                .map(Some)
                .map_err(SyncError::from)
        })
    }

    fn get_blob<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Result<Option<Vec<u8>>, SyncError>> {
        let store = Arc::clone(&self.store);
        let id = id.to_owned();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || store.get_blob(&id))
                .await
                .map_err(|err| SyncError::Effect {
                    effect: "get_blob",
                    reason: err.to_string(),
                })?
                .map_err(SyncError::from)
        })
    }
}

/// A body put in the blob store, with what the engine learns from parsing it.
struct Stored {
    blob: String,
    has_attachments: bool,
    snippet: Option<String>,
}
