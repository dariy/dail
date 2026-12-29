//! Account setup on the phone: provider → address (and servers for a custom one, *Find
//! servers*) → password → `add_account` → `test_account` → *Sync now*, like the desktop's
//! wizard and the TUI's.
//!
//! The password arrives as `text` events of the `password` field and goes straight into the
//! write-only `Secret` of `add_account` (or `set_password`), and on to the keyring; the field is
//! empty afterwards and no frame ever carries it. A failed test can be retried with another
//! password: the half-added account is removed first (`remove_account` with `confirm`; this
//! setup created it a moment ago). [`Setup::reenter`] opens the password step for an existing
//! account (a problem's *re-enter password* fix); another try keeps the account.
//!
//! [`Setup::servers`] is *Edit servers* (PAR-5): `app_front::servers::Form`'s two servers in the
//! same sheet, *Save and test* (`update_account` with the servers that changed, `test_account`),
//! then the answer, *Edit again* after a failure. Kotlin and Swift draw it as any setup sheet.
//!
//! [`Setup::addresses`] is *Sending addresses* (PAR-6): `app_front::identities::Form`'s list in
//! the sheet's choices (a tap edits the address), then one address with its name and its
//! signature of several lines, *Remove* and *Save*. Back returns to the list, then closes.
//!
//! [`Setup::device_login`] is *Also on this device* (RES-5): `app_front::device_login::Form`'s username
//! and password (`Field::Email`, `Field::Password`), the servers they go to in the note, the
//! trusted certificates as fingerprints and what changed as the warning, then the login test's
//! answer. No frame carries the password.
//!
//! On a profile without accounts the first step also offers *Connect to a dail server* (ADR 0017,
//! SRV-7): *Next* then opens that flow (`super::connect`) over the setup.

use app_core::{
    AccountId, AccountStatus, AppState, Command, CommandName, Endpoint, ProviderPreset, Secret,
};
use app_front::connect::{Availability, availability};
use app_front::device_login::{self, Keep, View};
use app_front::i18n::{self, Key};
use app_front::text::clean;

use super::{Act, Mobile};
use crate::event::{External, Field};
use crate::frame::{
    Button, Fingerprint, InputKind, PresetChoice, SetupField, SetupSheet, TextValue,
};
use crate::request::{Purpose, Reply, Request};

const PRESETS: [(ProviderPreset, Key, Key); 3] = [
    (
        ProviderPreset::Gmail,
        Key::PresetGmail,
        Key::PresetGmailHint,
    ),
    (
        ProviderPreset::Hostinger,
        Key::PresetHostinger,
        Key::PresetHostingerHint,
    ),
    (
        ProviderPreset::Custom,
        Key::PresetOther,
        Key::EnterTheServersYourselfOrFindThem,
    ),
];

/// Where the setup is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Step {
    /// Pick a provider.
    Preset,
    /// Address, name and (custom) servers.
    Address,
    /// The password.
    Password,
    /// `add_account` (or `set_password`) sent; waiting for the account's status.
    Test,
    /// *Edit servers* of an account that exists (PAR-5), its test included.
    Servers,
    /// *Sending addresses* of an account that exists (PAR-6).
    Addresses,
    /// *Also on this device*: the credentials dialog of an account (RES-5).
    Device,
}

/// What a setup button does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum SetupAct {
    /// Open the setup at its first step.
    Open,
    /// Choose a provider.
    Preset(ProviderPreset),
    /// Choose *Connect to a dail server* instead of a provider.
    Server,
    /// On to the next step.
    Next,
    /// Back a step, else close.
    Back,
    /// `discover_servers` for the typed address.
    Find,
    /// `add_account` or `set_password` with the typed password.
    Submit,
    /// Another password after a failed test.
    Retry,
    /// `sync_now` for the new account, and close.
    Sync,
    /// Open Google's App Password page in the browser (STORE-12).
    AppPasswords,
    /// *Keep it on this device too* after the dail server accepted a new password.
    Keep,
    /// *Edit again* after a failed test of *Edit servers*.
    EditAgain,
    /// *Show the new servers* of *Also on this device*.
    ShowServers,
    /// Edit this address of *Sending addresses*.
    EditAddress(String),
    /// *Add an address* of *Sending addresses*.
    AddAddress,
    /// *Remove* this address of *Sending addresses*.
    RemoveAddress(String),
}

/// The setup's state.
pub(super) struct Setup {
    step: Step,
    preset: ProviderPreset,
    /// *Connect to a dail server* is chosen instead of `preset`.
    server: bool,
    email: String,
    name: String,
    imap: String,
    smtp: String,
    password: String,
    /// Changes whenever the presenter replaces a field's text (found servers, a cleared
    /// password).
    version: u64,
    account: Option<AccountId>,
    /// Changing the password of `account` (which exists) instead of adding one.
    existing: bool,
    error: Option<String>,
    /// The address whose servers were asked for and not yet filled in.
    looking: Option<String>,
    /// Why the last `discover_servers` was refused.
    lookup_error: Option<String>,
    /// *Edit servers*: the form.
    servers: Option<app_front::servers::Form>,
    /// *Sending addresses*: the form.
    addresses: Option<app_front::identities::Form>,
    /// *Keep it on this device too*, after a password was changed (RES-2).
    keep: Option<Keep>,
    /// *Also on this device*: the form.
    device: Option<device_login::Form>,
}

impl std::fmt::Debug for Setup {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Never the password.
        f.debug_struct("Setup")
            .field("step", &self.step)
            .field("account", &self.account)
            .finish_non_exhaustive()
    }
}

impl Setup {
    /// The first step.
    pub(super) fn new() -> Self {
        Self {
            step: Step::Preset,
            preset: ProviderPreset::Gmail,
            server: false,
            email: String::new(),
            name: String::new(),
            imap: String::new(),
            smtp: String::new(),
            password: String::new(),
            version: 1,
            account: None,
            existing: false,
            error: None,
            looking: None,
            lookup_error: None,
            servers: None,
            addresses: None,
            keep: None,
            device: None,
        }
    }

    /// *Edit servers* of `account`; `None` if there is no such account.
    pub(super) fn servers(state: &AppState, account: AccountId) -> Option<Self> {
        let form = app_front::servers::Form::of(state, account)?;
        Some(Self {
            step: Step::Servers,
            email: form.email.clone(),
            account: Some(account),
            servers: Some(form),
            ..Self::new()
        })
    }

    /// *Sending addresses* of `account`; `None` if there is no such account.
    pub(super) fn addresses(state: &AppState, account: AccountId) -> Option<Self> {
        let form = app_front::identities::Form::of(state, account)?;
        Some(Self {
            step: Step::Addresses,
            email: form.email.clone(),
            account: Some(account),
            addresses: Some(form),
            ..Self::new()
        })
    }

    /// *Also on this device* of `account`; `None` where this device can keep no password.
    pub(super) fn device_login(state: &AppState, account: AccountId) -> Option<Self> {
        let form = device_login::Form::of(state, account)?;
        Some(Self {
            step: Step::Device,
            email: form.email.clone(),
            account: Some(account),
            device: Some(form),
            ..Self::new()
        })
    }

    /// The password step for `account`; `None` if there is no such account.
    pub(super) fn reenter(state: &AppState, account: AccountId) -> Option<Self> {
        let found = state.accounts.get(&account)?;
        Some(Self {
            step: Step::Password,
            preset: found.preset,
            email: found.email.clone(),
            account: Some(account),
            existing: true,
            ..Self::new()
        })
    }

    /// A field's typed text.
    pub(super) fn text(&mut self, field: Field, text: String) {
        if let Some(form) = self.addresses.as_mut() {
            if let Some(edit) = form.editing.as_mut() {
                match field {
                    Field::Email if !edit.own() => edit.email = text,
                    Field::Name => edit.name = text,
                    Field::Signature => edit.signature = text,
                    _ => {}
                }
            }
            return;
        }
        if let Some(form) = self.device.as_mut() {
            match field {
                Field::Email if form.typing() => form.login = text,
                Field::Password if form.typing() => form.password = text,
                _ => {}
            }
            return;
        }
        match field {
            Field::Email => self.email = text,
            Field::Name => self.name = text,
            Field::Imap => match self.servers.as_mut() {
                Some(form) => form.imap = text,
                None => self.imap = text,
            },
            Field::Smtp => match self.servers.as_mut() {
                Some(form) => form.smtp = text,
                None => self.smtp = text,
            },
            Field::Password => self.password = text,
            Field::To
            | Field::Cc
            | Field::Bcc
            | Field::Subject
            | Field::Body
            | Field::Query
            | Field::Server
            | Field::Code
            | Field::Signature => {}
        }
    }

    fn address_problem(&self) -> Option<String> {
        if app_front::compose::parse_addr(self.email.trim()).is_none_or(|a| a.name.is_some()) {
            return Some(i18n::s(Key::EnterEmail).to_owned());
        }
        // STORE-12: an address that needs OAuth2 stops here, before the password.
        if let Some(provider) = app_front::providers::oauth_only(&self.email) {
            return Some(i18n::f(Key::OauthOnly, &[("provider", provider)]));
        }
        if self.preset == ProviderPreset::Custom {
            for (name, text) in [("IMAP", &self.imap), ("SMTP", &self.smtp)] {
                if let Err(err) = Endpoint::parse(text.trim()) {
                    return Some(format!("{name}: {err}"));
                }
            }
        }
        None
    }

    /// The account's status: 0 waiting, 1 verified, 2 failed (with the error).
    fn status(&self, state: &AppState) -> (u8, Option<String>) {
        match self
            .account
            .and_then(|id| state.accounts.get(&id))
            .map(|a| &a.status)
        {
            None | Some(AccountStatus::Unverified) => (0, None),
            Some(AccountStatus::Verified { .. }) => (1, None),
            Some(AccountStatus::Failed { error, .. }) => (2, Some(i18n::message(error))),
        }
    }

    /// Takes the found servers once the lookup of `looking` is answered.
    fn take_discovery(&mut self, state: &AppState) {
        let Some(discovery) = &state.status.discovery else {
            return;
        };
        if self.looking.as_deref() != Some(discovery.email.as_str()) {
            return;
        }
        self.looking = None;
        if let Ok(found) = &discovery.found {
            self.imap = found.imap.to_string();
            self.smtp = found.smtp.to_string();
            self.version += 1;
        }
    }

    /// The password, moved out of the field (which the host is told to clear).
    fn take_password(&mut self) -> Secret {
        self.version += 1;
        Secret::new(std::mem::take(&mut self.password))
    }

    /// `set_password` for an existing account, else `add_account`.
    fn submit(&mut self) -> Option<Command> {
        if self.existing {
            let id = self.account?;
            let password = self.take_password();
            self.keep = Some(Keep::new(id, password.clone()));
            return Some(Command::SetPassword { id, password });
        }
        let custom = self.preset == ProviderPreset::Custom;
        let imap = custom
            .then(|| Endpoint::parse(self.imap.trim()).ok())
            .flatten();
        let smtp = custom
            .then(|| Endpoint::parse(self.smtp.trim()).ok())
            .flatten();
        let name = self.name.trim();
        let display_name = (!name.is_empty()).then(|| name.to_owned());
        Some(Command::AddAccount {
            preset: self.preset,
            email: self.email.trim().to_owned(),
            display_name,
            password: Some(self.take_password()),
            imap,
            smtp,
            login: None,
        })
    }

    /// Takes the reply to one of the setup's commands; returns the login test after
    /// `add_account`.
    pub(super) fn accept(&mut self, reply: &Reply) -> Option<Request> {
        let error = match &reply.result {
            Ok(Ok(_)) => None,
            Ok(Err(err)) => Some(i18n::message(&err.to_string())),
            Err(err) => Some(err.clone()),
        };
        match reply.name {
            CommandName::DiscoverServers => {
                // A refused lookup ends the wait; an answer otherwise arrives in the state.
                if let Some(error) = error {
                    self.looking = None;
                    self.lookup_error = Some(error);
                }
                None
            }
            CommandName::AddAccount => {
                let receipt = match &reply.result {
                    Ok(Ok(receipt)) => receipt,
                    _ => {
                        self.fail(error.unwrap_or_default());
                        return None;
                    }
                };
                match serde_json::from_value::<AccountId>(receipt.data["id"].clone()) {
                    Ok(id) => {
                        self.account = Some(id);
                        Some(Request::user(Command::TestAccount { id }))
                    }
                    Err(err) => {
                        self.fail(i18n::f(
                            Key::UnexpectedReceipt,
                            &[("error", &err.to_string())],
                        ));
                        None
                    }
                }
            }
            CommandName::SetDeviceCredentials => {
                if let Some(form) = self.device.as_mut() {
                    form.accept(error.map_or(Ok(()), Err));
                }
                None
            }
            _ => {
                if let Some(error) = error {
                    self.fail(error);
                }
                None
            }
        }
    }

    /// The sheet's title and step line.
    fn heading(&self) -> (&'static str, String) {
        let title = if self.step == Step::Servers {
            app_front::servers::Form::title()
        } else if self.step == Step::Device {
            device_login::Form::title()
        } else if let Some(form) = &self.addresses {
            form.title()
        } else if self.existing {
            i18n::s(Key::ChangePassword)
        } else {
            i18n::s(Key::AddAnAccount)
        };
        let step = match (self.existing, self.step) {
            (true, _) | (_, Step::Servers | Step::Addresses | Step::Device) => clean(&self.email),
            (false, Step::Preset) => i18n::s(Key::Provider1).to_owned(),
            (false, Step::Address) => i18n::s(Key::Address2).to_owned(),
            (false, Step::Password) => i18n::s(Key::Password3).to_owned(),
            (false, Step::Test) => i18n::s(Key::Connection4).to_owned(),
        };
        (title, step)
    }

    fn fail(&mut self, error: String) {
        self.error = Some(error);
        self.step = Step::Password;
    }

    /// Carries out a button; `false` closes the setup.
    fn act(&mut self, act: SetupAct, state: &AppState, out: &mut Vec<Request>) -> bool {
        match act {
            SetupAct::Open => {}
            SetupAct::Preset(preset) => {
                self.preset = preset;
                self.server = false;
            }
            SetupAct::Server => self.server = true,
            SetupAct::Next => match self.step {
                Step::Preset => self.step = Step::Address,
                Step::Address if self.address_problem().is_none() => self.step = Step::Password,
                Step::Address
                | Step::Password
                | Step::Test
                | Step::Servers
                | Step::Addresses
                | Step::Device => {}
            },
            SetupAct::Back => return self.back(),
            SetupAct::Find => {
                let email = self.email.trim().to_owned();
                if self.looking.is_none() {
                    out.push(Request {
                        purpose: Purpose::Setup,
                        cmd: Command::DiscoverServers {
                            email: email.clone(),
                        },
                    });
                    self.looking = Some(email);
                    self.lookup_error = None;
                }
            }
            SetupAct::Submit if self.step == Step::Servers => {
                if let Some(Ok(commands)) = self.servers.as_mut().map(|f| f.submit(state)) {
                    out.extend(commands.into_iter().map(Request::user));
                }
            }
            SetupAct::Submit if self.step == Step::Device => {
                if let Some(cmd) = self.device.as_mut().and_then(|f| f.submit(state)) {
                    // The host clears its password field.
                    self.version += 1;
                    out.push(Request {
                        purpose: Purpose::Setup,
                        cmd,
                    });
                }
            }
            SetupAct::ShowServers => {
                if let Some(form) = self.device.as_mut() {
                    form.review(state);
                    self.version += 1;
                }
            }
            SetupAct::Submit if self.step == Step::Addresses => {
                if let Some(Ok(commands)) = self.addresses.as_mut().map(|f| f.submit(state)) {
                    out.extend(commands.into_iter().map(Request::user));
                }
            }
            SetupAct::EditAddress(email) => {
                if let Some(form) = self.addresses.as_mut() {
                    form.edit(state, &email);
                    // Other texts in the same fields.
                    self.version += 1;
                }
            }
            SetupAct::AddAddress => {
                if let Some(form) = self.addresses.as_mut() {
                    form.add();
                    self.version += 1;
                }
            }
            SetupAct::RemoveAddress(email) => {
                if let Some(form) = self.addresses.as_mut() {
                    out.extend(form.remove(&email).map(Request::user));
                    form.back();
                }
            }
            SetupAct::EditAgain => {
                if let Some(form) = self.servers.as_mut() {
                    form.edit();
                }
                if let Some(form) = self.device.as_mut() {
                    form.edit();
                }
            }
            SetupAct::Submit => {
                if self.step == Step::Password
                    && !self.password.is_empty()
                    && let Some(cmd) = self.submit()
                {
                    out.push(Request {
                        purpose: Purpose::Setup,
                        cmd,
                    });
                    self.error = None;
                    self.step = Step::Test;
                }
            }
            SetupAct::Keep => {
                let cmd = self.keep.as_mut().and_then(|keep| keep.command(state));
                out.extend(cmd.map(Request::user));
            }
            SetupAct::Retry => {
                if !self.existing
                    && let Some(id) = self.account.take()
                {
                    out.push(Request::user(Command::RemoveAccount { id, confirm: true }));
                }
                self.step = Step::Password;
            }
            // The presenter opens the page; the setup stays as it is.
            SetupAct::AppPasswords => {}
            SetupAct::Sync => {
                if let Some(id) = self.account {
                    out.push(Request::user(Command::SyncNow { account: Some(id) }));
                }
                return false;
            }
        }
        true
    }

    /// Back a step; `false` closes the setup.
    pub(super) fn back(&mut self) -> bool {
        match self.step {
            Step::Address => self.step = Step::Preset,
            Step::Password if !self.existing => self.step = Step::Address,
            Step::Addresses => {
                return self
                    .addresses
                    .as_mut()
                    .is_some_and(app_front::identities::Form::back);
            }
            Step::Preset | Step::Password | Step::Test | Step::Servers | Step::Device => {
                return false;
            }
        }
        true
    }
}

impl Mobile {
    /// Opens the setup at its first step.
    pub(super) fn open_setup(&mut self) {
        self.setup = Some(Setup::new());
    }

    /// Opens *Edit servers* of `account` (its *Edit servers…* action, PAR-5).
    pub(super) fn open_servers(&mut self, state: &AppState, account: AccountId) {
        if let Some(setup) = Setup::servers(state, account) {
            self.setup = Some(setup);
        }
    }

    /// Opens *Sending addresses* of `account` (its *Sending addresses…* action, PAR-6).
    pub(super) fn open_addresses(&mut self, state: &AppState, account: AccountId) {
        if let Some(setup) = Setup::addresses(state, account) {
            self.setup = Some(setup);
        }
    }

    /// Opens *Also on this device* of `account` (its *Also on this device…* action, RES-5).
    pub(super) fn open_device_login(&mut self, state: &AppState, account: AccountId) {
        if let Some(setup) = Setup::device_login(state, account) {
            self.setup = Some(setup);
        }
    }

    /// Opens the password form of `account`.
    pub(super) fn open_reenter(&mut self, state: &AppState, account: AccountId) {
        if let Some(setup) = Setup::reenter(state, account) {
            self.setup = Some(setup);
        }
    }

    /// A setup button. A button of the step it left runs no more, until the next frame (a
    /// double tap of *Next* would act in the next step); one of the same step still does (a
    /// provider, then *Next*).
    pub(super) fn setup_act(&mut self, act: SetupAct, state: &AppState) -> Vec<Request> {
        let out = self.setup_act_now(act, state);
        self.steps.setup = self.setup_step();
        out
    }

    fn setup_act_now(&mut self, act: SetupAct, state: &AppState) -> Vec<Request> {
        let mut out = Vec::new();
        if act == SetupAct::Open {
            self.open_setup();
            return out;
        }
        if act == SetupAct::AppPasswords {
            self.externals.push(External::OpenUrl {
                url: app_front::providers::GMAIL_APP_PASSWORDS.to_owned(),
            });
            return out;
        }
        // *Connect to a dail server* chosen: its flow opens over the setup.
        if act == SetupAct::Next
            && self
                .setup
                .as_ref()
                .is_some_and(|s| s.step == Step::Preset && s.server)
        {
            self.open_connect();
            return out;
        }
        if let Some(setup) = self.setup.as_mut()
            && !setup.act(act, state, &mut out)
        {
            self.setup = None;
        }
        out
    }

    fn setup_button(&mut self, label: &str, act: SetupAct) -> Button {
        Button {
            icon: None,
            label: label.to_owned(),
            action: self.add(Act::Setup(act)),
        }
    }

    /// The setup sheet, while open.
    pub(super) fn setup_sheet(&mut self, state: &AppState) -> Option<SetupSheet> {
        let mut setup = self.setup.take()?;
        // This phone was unlinked, or the account is gone: nothing left to type for.
        let gone = |form: &device_login::Form| !device_login::offered(state, form.account);
        if setup.device.as_ref().is_some_and(gone) {
            return None;
        }
        if let Some(form) = setup.device.as_mut() {
            form.sync(state);
        }
        setup.take_discovery(state);
        if let Some(form) = setup.addresses.as_mut() {
            form.settle(state);
        }
        let sheet = self.draw_setup(&mut setup, state);
        self.setup = Some(setup);
        Some(sheet)
    }

    /// The setup's step, for its buttons' scope (`table::Steps::setup`): its title and step, or
    /// *Connect to a dail server* over it.
    pub(super) fn setup_step(&self) -> Option<u64> {
        if self.connect.is_some() {
            return Some(super::table::digest("connect"));
        }
        self.setup
            .as_ref()
            .map(|setup| super::table::digest(("setup", setup.heading())))
    }

    fn draw_setup(&mut self, setup: &mut Setup, state: &AppState) -> SetupSheet {
        let (title, step) = setup.heading();
        let field = |field, label: &str, hint: &str, input, text: &str| SetupField {
            field,
            label: label.to_owned(),
            hint: hint.to_owned(),
            input,
            value: TextValue {
                text: text.to_owned(),
                version: setup.version,
            },
        };
        let mut presets = Vec::new();
        let mut fields = Vec::new();
        let mut note = None;
        let mut error = None;
        let mut busy = false;
        let mut warning = None;
        let mut fingerprints = Vec::new();
        let mut actions = Vec::new();
        let back_label = match setup.step {
            Step::Preset => i18n::s(Key::Cancel),
            Step::Password if setup.existing => i18n::s(Key::Cancel),
            Step::Test => i18n::s(Key::Close),
            Step::Servers if setup.servers.as_ref().is_some_and(|f| f.submitted()) => {
                i18n::s(Key::Close)
            }
            Step::Device if setup.device.as_ref().is_some_and(|f| !f.typing()) => {
                i18n::s(Key::Close)
            }
            Step::Servers | Step::Device => i18n::s(Key::Cancel),
            Step::Addresses
                if setup
                    .addresses
                    .as_ref()
                    .is_some_and(|f| f.editing.is_none()) =>
            {
                i18n::s(Key::Close)
            }
            Step::Addresses => i18n::s(Key::Back),
            Step::Address | Step::Password => i18n::s(Key::Back),
        };
        match setup.step {
            Step::Preset => {
                for (preset, label, hint) in PRESETS {
                    presets.push(PresetChoice {
                        label: i18n::s(label).to_owned(),
                        hint: i18n::s(hint).to_owned(),
                        selected: !setup.server && setup.preset == preset,
                        action: self.add(Act::Setup(SetupAct::Preset(preset))),
                    });
                }
                // SRV-7: a profile without accounts can mirror a dail server instead.
                if availability(state) == Availability::Open {
                    presets.push(PresetChoice {
                        label: i18n::s(Key::ConnectToServer).to_owned(),
                        hint: i18n::s(Key::ConnectToServerDetail).to_owned(),
                        selected: setup.server,
                        action: self.add(Act::Setup(SetupAct::Server)),
                    });
                } else {
                    setup.server = false;
                }
                actions.push(self.setup_button(i18n::s(Key::Next), SetupAct::Next));
            }
            Step::Address => {
                fields.push(field(
                    Field::Email,
                    i18n::s(Key::EmailAddress),
                    "you@example.com",
                    InputKind::Email,
                    &setup.email,
                ));
                fields.push(field(
                    Field::Name,
                    i18n::s(Key::NameOptional),
                    i18n::s(Key::ShownInTheDrawer),
                    InputKind::Name,
                    &setup.name,
                ));
                if setup.preset == ProviderPreset::Custom {
                    fields.push(field(
                        Field::Imap,
                        i18n::s(Key::ImapServer),
                        "imap.example.com:993",
                        InputKind::Server,
                        &setup.imap,
                    ));
                    fields.push(field(
                        Field::Smtp,
                        i18n::s(Key::SmtpServer),
                        "smtp.example.com:465",
                        InputKind::Server,
                        &setup.smtp,
                    ));
                    let email = setup.email.trim();
                    note = Some(match (&state.status.discovery, &setup.lookup_error) {
                        _ if setup.looking.is_some() => i18n::s(Key::Looking).to_owned(),
                        (_, Some(error)) => clean(error),
                        (Some(d), None) if d.email == email => match &d.found {
                            Ok(found) => {
                                clean(&i18n::f(Key::FoundAt, &[("source", &found.source)]))
                            }
                            Err(error) => {
                                clean(&i18n::f(Key::NotFound, &[("error", &error.to_string())]))
                            }
                        },
                        (None | Some(_), None) => i18n::s(Key::ServersNote).to_owned(),
                    });
                    busy = setup.looking.is_some();
                    let valid =
                        app_front::compose::parse_addr(email).is_some_and(|a| a.name.is_none());
                    if valid && setup.looking.is_none() {
                        actions.push(self.setup_button(i18n::s(Key::FindServers), SetupAct::Find));
                    }
                }
                let problem = setup.address_problem();
                if problem.is_none() {
                    actions.push(self.setup_button(i18n::s(Key::Next), SetupAct::Next));
                } else if !setup.email.trim().is_empty() {
                    error = problem;
                }
            }
            Step::Password => {
                let label = if setup.preset == ProviderPreset::Gmail {
                    i18n::s(Key::AppPassword)
                } else {
                    i18n::s(Key::Password)
                };
                fields.push(field(Field::Password, label, "", InputKind::Password, ""));
                if setup.preset == ProviderPreset::Gmail {
                    actions.push(
                        self.setup_button(i18n::s(Key::CreateAppPassword), SetupAct::AppPasswords),
                    );
                }
                note = Some(i18n::s(Key::KeystoreOnly).to_owned());
                error = setup.error.as_deref().map(clean);
                if !setup.password.is_empty() {
                    let label = if setup.existing {
                        i18n::s(Key::SaveAndTest)
                    } else {
                        i18n::s(Key::AddAndTest)
                    };
                    actions.push(self.setup_button(label, SetupAct::Submit));
                }
            }
            Step::Servers => {
                use app_front::servers::Test;
                match setup.servers.as_ref() {
                    Some(form) if form.submitted() => match form.test(state) {
                        Test::Waiting => {
                            busy = true;
                            note = Some(clean(&i18n::f(Key::SigningIn, &[("email", &form.email)])));
                        }
                        Test::Verified => note = Some(i18n::s(Key::ConnectedLogin).to_owned()),
                        Test::Failed(failure) => {
                            error = Some(clean(&i18n::f(
                                Key::LoginFailedColon,
                                &[("error", &failure)],
                            )));
                            actions.push(
                                self.setup_button(i18n::s(Key::EditAgain), SetupAct::EditAgain),
                            );
                        }
                    },
                    Some(form) => {
                        fields.push(field(
                            Field::Imap,
                            i18n::s(Key::ImapServer),
                            "imap.example.com:993",
                            InputKind::Server,
                            &form.imap,
                        ));
                        fields.push(field(
                            Field::Smtp,
                            i18n::s(Key::SmtpServer),
                            "smtp.example.com:465",
                            InputKind::Server,
                            &form.smtp,
                        ));
                        note = Some(i18n::s(Key::HostPortHint).to_owned());
                        match form.problem() {
                            Some(problem) => error = Some(clean(&problem)),
                            None => actions.push(
                                self.setup_button(i18n::s(Key::SaveAndTest), SetupAct::Submit),
                            ),
                        }
                    }
                    None => {}
                }
            }
            Step::Addresses => {
                if let Some(form) = setup.addresses.as_ref() {
                    match form.editing.as_ref() {
                        None => {
                            for row in form.rows(state) {
                                presets.push(PresetChoice {
                                    label: clean(&row.email),
                                    hint: row.detail,
                                    selected: false,
                                    action: self.add(Act::Setup(SetupAct::EditAddress(row.email))),
                                });
                            }
                            actions.push(
                                self.setup_button(i18n::s(Key::AddAddress), SetupAct::AddAddress),
                            );
                        }
                        Some(edit) => {
                            if !edit.own() {
                                fields.push(field(
                                    Field::Email,
                                    i18n::s(Key::EmailAddress),
                                    "sales@example.org",
                                    InputKind::Email,
                                    &edit.email,
                                ));
                            }
                            let account = state.accounts.get(&form.account);
                            fields.push(field(
                                Field::Name,
                                i18n::s(Key::NameOptional),
                                &account.map_or_else(String::new, |a| clean(&a.display_name)),
                                InputKind::Name,
                                &edit.name,
                            ));
                            fields.push(field(
                                Field::Signature,
                                i18n::s(Key::SignatureOptional),
                                "",
                                InputKind::Multiline,
                                &edit.signature,
                            ));
                            note = Some(i18n::s(Key::SignatureHint).to_owned());
                            if let Some(email) = edit.saved().filter(|_| !edit.own()) {
                                let act = SetupAct::RemoveAddress(email.to_owned());
                                actions.push(self.setup_button(i18n::s(Key::Remove), act));
                            }
                            match form.problem(state) {
                                Some(problem) => {
                                    error =
                                        (!edit.email.trim().is_empty()).then(|| clean(&problem));
                                }
                                None => {
                                    actions.push(
                                        self.setup_button(i18n::s(Key::Save), SetupAct::Submit),
                                    );
                                }
                            }
                        }
                    }
                }
            }
            Step::Device => {
                use device_login::Outcome;
                if let Some(form) = setup.device.as_ref() {
                    match form.outcome(state) {
                        Some(Outcome::Testing) => {
                            busy = true;
                            note = Some(clean(&i18n::f(Key::SigningIn, &[("email", &form.email)])));
                        }
                        Some(Outcome::Kept(text)) => note = Some(text.to_owned()),
                        Some(Outcome::Failed(failure)) => {
                            error = Some(clean(&failure));
                            actions.push(
                                self.setup_button(i18n::s(Key::EditAgain), SetupAct::EditAgain),
                            );
                        }
                        None => {
                            warning = form.warning().map(str::to_owned);
                            fields.push(field(
                                Field::Email,
                                i18n::s(Key::Username),
                                form.keeps_login(state).unwrap_or(&form.email),
                                InputKind::Email,
                                &form.login,
                            ));
                            fields.push(field(
                                Field::Password,
                                i18n::s(Key::Password),
                                "",
                                InputKind::Password,
                                "",
                            ));
                            let mut lines = Vec::new();
                            // The field shows its hint only while it is being typed in.
                            if let Some(kept) = form.keeps_login(state) {
                                lines.extend([
                                    format!("{}: {kept}", i18n::s(Key::Username)),
                                    String::new(),
                                ]);
                            }
                            lines.push(i18n::s(Key::PasswordGoesTo).to_owned());
                            for server in form.servers() {
                                lines.push(format!("{}: {}", server.label, server.text));
                                lines.extend(server.changed);
                            }
                            note = Some(format!(
                                "{}\n\n{}\n\n{}",
                                lines.join("\n"),
                                i18n::s(Key::DeviceLoginHint),
                                i18n::s(Key::DeviceLoginLost)
                            ));
                            for (i, pin) in form.pins().into_iter().enumerate() {
                                let label = if i == 0 {
                                    // The first one carries the heading of the list.
                                    format!("{}\n{}", i18n::s(Key::TrustedCertificates), pin.title)
                                } else {
                                    pin.title
                                };
                                let lines = pin.lines;
                                fingerprints.push(Fingerprint { label, lines });
                            }
                            error = form.problem(state).map(str::to_owned);
                            if form.moved(state) {
                                actions.push(self.setup_button(
                                    i18n::s(Key::ShowNewServers),
                                    SetupAct::ShowServers,
                                ));
                            } else if form.ready(state) {
                                actions.push(
                                    self.setup_button(i18n::s(Key::SaveAndTest), SetupAct::Submit),
                                );
                            }
                        }
                    }
                }
            }
            Step::Test => match setup.status(state) {
                (1, _) => {
                    note = Some(i18n::s(Key::ConnectedLogin).to_owned());
                    match setup.keep.as_ref().and_then(|keep| keep.view(state)) {
                        None => {}
                        Some(View::Offer(text)) => {
                            note = Some(text);
                            actions.push(
                                self.setup_button(i18n::s(Key::KeepOnDevice), SetupAct::Keep),
                            );
                        }
                        Some(View::Testing) => {
                            busy = true;
                            note = Some(clean(&i18n::f(
                                Key::SigningIn,
                                &[("email", setup.email.trim())],
                            )));
                        }
                        Some(View::Kept) => note = Some(i18n::s(Key::KeptOnDevice).to_owned()),
                        Some(View::Failed(failure)) => {
                            error = Some(clean(&i18n::f(
                                Key::LoginFailedColon,
                                &[("error", &failure)],
                            )));
                        }
                    }
                    actions.push(self.setup_button(i18n::s(Key::SyncNow), SetupAct::Sync));
                }
                (2, failure) => {
                    error = Some(clean(&i18n::f(
                        Key::LoginFailedColon,
                        &[("error", &failure.unwrap_or_default())],
                    )));
                    actions
                        .push(self.setup_button(i18n::s(Key::TryAnotherPassword), SetupAct::Retry));
                }
                _ => {
                    busy = true;
                    note = Some(clean(&i18n::f(
                        Key::SigningIn,
                        &[("email", setup.email.trim())],
                    )));
                }
            },
        }
        let mut back = self.setup_button(back_label, SetupAct::Back);
        if back_label == i18n::s(Key::Back) {
            // A left arrow, as every other Back (Cancel and Close stay words).
            back.icon = Some("arrow_back".to_owned());
        }
        SetupSheet {
            title: title.to_owned(),
            step,
            presets,
            fields,
            note,
            error,
            warning,
            fingerprints,
            busy,
            actions,
            back,
        }
    }
}
