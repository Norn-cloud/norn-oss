#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ToolFile {
    Cargo,
    Rustfmt,
    RustToolchain,
    CargoConfig,
    Clippy,
    Deny,
    Nextest,
    Gitleaks,
}

impl ToolFile {
    pub(crate) const ALL: [Self; 8] = [
        Self::Cargo,
        Self::Rustfmt,
        Self::RustToolchain,
        Self::CargoConfig,
        Self::Clippy,
        Self::Deny,
        Self::Nextest,
        Self::Gitleaks,
    ];

    pub(crate) const fn path(self) -> &'static str {
        match self {
            Self::Cargo => "Cargo.toml",
            Self::Rustfmt => "rustfmt.toml",
            Self::RustToolchain => "rust-toolchain.toml",
            Self::CargoConfig => ".cargo/config.toml",
            Self::Clippy => "clippy.toml",
            Self::Deny => "deny.toml",
            Self::Nextest => ".config/nextest.toml",
            Self::Gitleaks => ".gitleaks.toml",
        }
    }

    pub(crate) fn matches(self, path: &str) -> bool {
        let suffix = self.path();
        path == suffix
            || path
                .strip_suffix(suffix)
                .is_some_and(|prefix| prefix.ends_with('/'))
    }

    pub(crate) fn find(path: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|tool| tool.matches(path))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ExternalMarkdown {
    AgentSkill,
}

impl ExternalMarkdown {
    pub(crate) const ALL: [Self; 1] = [Self::AgentSkill];

    pub(crate) const fn path(self) -> &'static str {
        match self {
            Self::AgentSkill => "SKILL.md",
        }
    }

    pub(crate) fn matches(self, path: &str) -> bool {
        path.rsplit('/').next() == Some(self.path())
    }
}

pub(crate) fn allowed(target: &str) -> bool {
    ToolFile::find(target).is_some()
        || ExternalMarkdown::ALL
            .into_iter()
            .any(|format| format.matches(target))
}
