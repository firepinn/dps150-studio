// SPDX-License-Identifier: GPL-3.0-only
//! Updates from the project's GitHub releases. Checking asks GitHub for the
//! latest release; installing downloads that release's archive for this
//! platform, verifies it (GitHub's SHA-256 digest of the file and the
//! project's Ed25519 signature inside it) and replaces the program. Both run
//! on a worker thread; the window polls the result.

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

use self_update::backends::github;

/// How often an automatic check may ask GitHub.
pub const CHECK_EVERY: Duration = Duration::from_secs(24 * 60 * 60);

/// The public half of the key the release workflow signs archives with.
const VERIFYING_KEY: &[u8; 32] = include_bytes!("../assets/update-key.pub");

/// Where the program lies in a release archive, as the release workflow packs it.
pub const ARCHIVE_FOLDER: &str = "dps150-studio-{{ version }}-{{ target }}/{{ bin }}";

const OWNER: &str = "firepinn";
const REPO: &str = "dps150-studio";
const BIN: &str = "dps150-studio";

/// The release page, for when installing here is not possible.
pub const RELEASES_URL: &str = "https://github.com/firepinn/dps150-studio/releases/latest";

/// The part of a release archive's name that says which platform it is for.
fn platform() -> Option<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => Some("linux-x86_64"),
        ("windows", "x86_64") => Some("windows-x86_64"),
        _ => None,
    }
}

/// Whether this copy may replace itself. Packaged copies (Flatpak, a distro
/// package) are updated by their package manager, and platforms without a
/// release archive can only be pointed at the release page.
pub fn can_install() -> bool {
    platform().is_some() && std::env::var_os("FLATPAK_ID").is_none()
}

#[derive(Clone, Debug, PartialEq)]
pub enum State {
    Idle,
    Checking,
    UpToDate,
    Available {
        version: String,
    },
    Installing {
        version: String,
    },
    /// Installed; the running program is still the old one until a restart.
    Installed {
        version: String,
    },
    /// The check got no answer, with the reason.
    Unreachable(String),
    /// The download, the verification or the install failed, with the reason.
    Failed(String),
}

enum Done {
    Checked(Result<Option<String>, String>),
    Installed(Result<String, String>),
}

/// Where releases come from and which signatures are trusted: GitHub and the
/// project's key for the program, a local server and a key of their own for
/// the tests.
#[derive(Clone, Debug)]
pub struct Source {
    pub api: String,
    pub keys: Vec<[u8; 32]>,
    /// Where the new program goes; `None` replaces the running one.
    pub install_into: Option<PathBuf>,
}

impl Source {
    pub fn github() -> Source {
        Source {
            api: "https://api.github.com".into(),
            keys: vec![*VERIFYING_KEY],
            install_into: None,
        }
    }

    fn builder(&self) -> github::UpdateBuilder {
        let mut b = github::Update::configure();
        b.repo_owner(OWNER)
            .repo_name(REPO)
            .api_base_url(self.api.as_str())
            .bin_name(BIN)
            .current_version(crate::VERSION)
            .no_confirm(true)
            .show_output(false)
            .show_download_progress(false)
            .timeout(Duration::from_secs(30))
            .verifying_keys(self.keys.clone());
        if let Some(p) = platform() {
            b.target(p).bin_path_in_archive(ARCHIVE_FOLDER);
        }
        if let Some(path) = &self.install_into {
            b.bin_install_path(path);
        }
        b
    }

    /// The newest released version, if it is newer than this one.
    fn newest(&self) -> Result<Option<String>, String> {
        let newer = self
            .builder()
            .build()
            .and_then(|u| u.is_update_available())
            .map_err(|e| e.to_string())?;
        Ok(newer.map(|r| r.version().to_owned()))
    }

    fn install(&self) -> Result<String, String> {
        let status = self
            .builder()
            .build()
            .and_then(|u| u.update())
            .map_err(|e| e.to_string())?;
        Ok(status.version().to_owned())
    }
}

pub struct Updater {
    pub state: State,
    source: Source,
    rx: Option<Receiver<Done>>,
}

impl Updater {
    pub fn new() -> Updater {
        Updater::from(Source::github())
    }

    pub fn from(source: Source) -> Updater {
        Updater {
            state: State::Idle,
            source,
            rx: None,
        }
    }

    pub fn busy(&self) -> bool {
        self.rx.is_some()
    }

    fn spawn(&mut self, ctx: &egui::Context, work: impl FnOnce() -> Done + Send + 'static) {
        let (tx, rx) = channel();
        let ctx = ctx.clone();
        let spawned = std::thread::Builder::new()
            .name("update".into())
            .spawn(move || {
                let _ = tx.send(work());
                ctx.request_repaint();
            });
        match spawned {
            Ok(_) => self.rx = Some(rx),
            Err(e) => self.state = State::Failed(e.to_string()),
        }
    }

    /// Asks GitHub for the latest release.
    pub fn check(&mut self, ctx: &egui::Context) {
        if self.busy() {
            return;
        }
        self.state = State::Checking;
        let source = self.source.clone();
        self.spawn(ctx, move || Done::Checked(source.newest()));
    }

    /// Downloads, verifies and installs the latest release.
    pub fn install(&mut self, ctx: &egui::Context) {
        let State::Available { version } = &self.state else {
            return;
        };
        if self.busy() || !can_install() {
            return;
        }
        self.state = State::Installing {
            version: version.clone(),
        };
        let source = self.source.clone();
        self.spawn(ctx, move || Done::Installed(source.install()));
    }

    /// Takes the worker's answer, if it has one. Returns the version a check
    /// found, so the window can say so once.
    pub fn poll(&mut self) -> Option<String> {
        let done = self.rx.as_ref()?.try_recv().ok()?;
        self.rx = None;
        match done {
            Done::Checked(Ok(Some(version))) => {
                self.state = State::Available {
                    version: version.clone(),
                };
                return Some(version);
            }
            Done::Checked(Ok(None)) => self.state = State::UpToDate,
            Done::Installed(Ok(version)) => self.state = State::Installed { version },
            Done::Checked(Err(e)) => self.state = State::Unreachable(e),
            Done::Installed(Err(e)) => self.state = State::Failed(e),
        }
        None
    }
}

impl Default for Updater {
    fn default() -> Self {
        Self::new()
    }
}

/// Starts the installed version in place of this one.
pub fn restart() -> String {
    match self_update::restart::restart() {
        Ok(never) => match never {},
        Err(e) => e.to_string(),
    }
}
