use std::ffi::OsString;
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[doc = "`pub struct StorageServices`"]
pub struct StorageServices {
    #[doc = "`pub analytics: bool`"]
    pub analytics: bool,
    #[doc = "`pub search: bool`"]
    pub search: bool,
    #[doc = "`pub git: GitHosting`"]
    pub git: GitHosting,
    #[doc = "`pub agents: bool`"]
    pub agents: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[doc = "`pub enum GitHosting`"]
pub enum GitHosting {
    #[default]
    #[doc = "`Disabled`"]
    Disabled,
    #[doc = "`Governed`"]
    Governed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[doc = "`pub enum ActorKind`"]
pub enum ActorKind {
    #[doc = "`Cell`"]
    Cell,
    #[doc = "`Analytics`"]
    Analytics,
    #[doc = "`Search`"]
    Search,
    #[doc = "`Git`"]
    Git,
    #[doc = "`Agent`"]
    Agent,
}

impl ActorKind {
    pub(crate) fn for_path(path: &str) -> Self {
        let mut segments = path.split('/').skip(1);
        match (segments.next(), segments.next()) {
            (Some("v2"), Some("analytics")) => Self::Analytics,
            (Some("v2"), Some("search")) => Self::Search,
            (Some("v2"), Some("agents")) => Self::Agent,
            (Some("git"), _) => Self::Git,
            _ => Self::Cell,
        }
    }
}

#[doc = "`pub fn switch(name: &str, value: Option<OsString>) -> Result<bool, String>`\n\n# Errors\n\n`Result<bool, String>`"]
pub fn switch(name: &str, value: Option<OsString>) -> Result<bool, String> {
    value.map_or(Ok(false), |value| {
        value
            .to_str()
            .and_then(|value| value.parse::<bool>().ok())
            .ok_or_else(|| format!("{name} must be true or false"))
    })
}

impl StorageServices {
    #[doc = "`pub fn from_lookup<F>(mut lookup: F) -> Result<Self, String>`\n\n# Errors\n\n`Result<Self, String>`"]
    pub fn from_lookup<F>(mut lookup: F) -> Result<Self, String>
    where
        F: FnMut(&str) -> Option<OsString>,
    {
        let mut flag = |name: &str| switch(name, lookup(name));
        Ok(Self {
            analytics: flag("NORN_ANALYTICS_ENABLED")?,
            search: flag("NORN_SEARCH_ENABLED")?,
            git: if flag("NORN_GIT_HOSTING_ENABLED")? {
                GitHosting::Governed
            } else {
                GitHosting::Disabled
            },
            agents: flag("NORN_AGENTS_ENABLED")?,
        })
    }

    #[doc = "`pub fn directory(self, endpoint: &str, dir: Option<PathBuf>) -> Result<Option<PathBuf>, &'static str>`\n\n# Errors\n\n`Result<Option<PathBuf>, &'static str>`"]
    pub fn directory(
        self,
        endpoint: &str,
        dir: Option<PathBuf>,
    ) -> Result<Option<PathBuf>, &'static str> {
        if self == Self::default() {
            return Ok(None);
        }
        let secure = endpoint.parse::<http::Uri>().is_ok_and(|uri| {
            uri.scheme() == Some(&http::uri::Scheme::HTTPS)
                && uri.host().is_some_and(|host| !host.is_empty())
        });
        if !secure {
            return Err("storage services require an HTTPS engine endpoint");
        }
        let path = dir
            .filter(|d| !d.as_os_str().as_encoded_bytes().trim_ascii().is_empty())
            .ok_or("storage services require NORN_LAKE_DIR")?;
        Ok(Some(path))
    }

    pub(crate) const fn enabled(self, actor: ActorKind) -> bool {
        match actor {
            ActorKind::Cell => true,
            ActorKind::Analytics => self.analytics,
            ActorKind::Search => self.search,
            ActorKind::Git => matches!(self.git, GitHosting::Governed),
            ActorKind::Agent => self.agents,
        }
    }

    #[doc = "`pub fn actors(self) -> impl Iterator<Item`"]
    pub fn actors(self) -> impl Iterator<Item = ActorKind> {
        [
            ActorKind::Cell,
            ActorKind::Analytics,
            ActorKind::Search,
            ActorKind::Git,
            ActorKind::Agent,
        ]
        .into_iter()
        .filter(move |actor| self.enabled(*actor))
    }
}
