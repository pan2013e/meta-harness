use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use serde::{Deserialize, Serialize};
use std::path::{Component, Path};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AccessScopeSpec {
    #[serde(skip_serializing_if = "is_false")]
    pub read_only: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub writable_paths: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub read_only_paths: Vec<String>,
}

fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Debug, thiserror::Error)]
pub enum ScopeViolation {
    #[error("Invalid workspace glob {0:?}. Use a relative path without parent components.")]
    InvalidGlob(String),
    #[error(
        "Write outside the permitted paths: {0}. Ask @orchestrator if a shared change is needed."
    )]
    WriteDenied(String),
}

impl AccessScopeSpec {
    pub fn validate(mut self) -> Result<Self, ScopeViolation> {
        for pattern in self
            .writable_paths
            .iter_mut()
            .chain(&mut self.read_only_paths)
        {
            *pattern = pattern.replace('\\', "/");
            glob(pattern)?;
        }
        Ok(self)
    }
}

#[derive(Debug, Clone)]
pub struct EffectiveAccessScope {
    pub read_only: bool,
    member_writable: GlobSet,
    task_writable: GlobSet,
    inherited_writable: Vec<GlobSet>,
    denied: GlobSet,
    member: AccessScopeSpec,
    task: AccessScopeSpec,
    inherited: Vec<AccessScopeSpec>,
}

impl Default for EffectiveAccessScope {
    fn default() -> Self {
        Self {
            read_only: false,
            member_writable: GlobSet::empty(),
            task_writable: GlobSet::empty(),
            inherited_writable: Vec::new(),
            denied: GlobSet::empty(),
            member: AccessScopeSpec::default(),
            task: AccessScopeSpec::default(),
            inherited: Vec::new(),
        }
    }
}

impl EffectiveAccessScope {
    pub fn resolve(
        member: &AccessScopeSpec,
        task: &AccessScopeSpec,
    ) -> Result<Self, ScopeViolation> {
        Self::resolve_with_inherited(member, task, &[])
    }

    pub fn resolve_with_inherited(
        member: &AccessScopeSpec,
        task: &AccessScopeSpec,
        inherited: &[AccessScopeSpec],
    ) -> Result<Self, ScopeViolation> {
        let member = member.clone().validate()?;
        let task = task.clone().validate()?;
        let inherited = inherited
            .iter()
            .cloned()
            .map(AccessScopeSpec::validate)
            .collect::<Result<Vec<_>, _>>()?;
        let inherited_writable = inherited
            .iter()
            .filter(|scope| !scope.writable_paths.is_empty())
            .map(|scope| compile(&scope.writable_paths))
            .collect::<Result<Vec<_>, _>>()?;
        let denied = compile(
            [&member, &task]
                .into_iter()
                .chain(&inherited)
                .flat_map(|scope| &scope.read_only_paths),
        )?;
        Ok(Self {
            read_only: member.read_only
                || task.read_only
                || inherited.iter().any(|scope| scope.read_only),
            member_writable: compile(&member.writable_paths)?,
            task_writable: compile(&task.writable_paths)?,
            inherited_writable,
            denied,
            member,
            task,
            inherited,
        })
    }

    pub fn has_restrictions(&self) -> bool {
        self.read_only
            || !self.member_writable.is_empty()
            || !self.task_writable.is_empty()
            || !self.inherited_writable.is_empty()
            || !self.denied.is_empty()
    }

    pub fn same_permissions(&self, other: &Self) -> bool {
        self.member == other.member && self.task == other.task && self.inherited == other.inherited
    }

    pub fn allows_write(&self, relative: &Path) -> Result<(), ScopeViolation> {
        if self.read_only
            || relative.as_os_str().is_empty()
            || !relative.components().all(|part| match part {
                Component::Normal(name) => crate::scoped_file::valid_name(name),
                _ => false,
            })
            || self.denied.is_match(relative)
            || (!self.member_writable.is_empty() && !self.member_writable.is_match(relative))
            || (!self.task_writable.is_empty() && !self.task_writable.is_match(relative))
            || self
                .inherited_writable
                .iter()
                .any(|scope| !scope.is_match(relative))
        {
            Err(ScopeViolation::WriteDenied(relative.display().to_string()))
        } else {
            Ok(())
        }
    }

    pub fn prompt_instructions(&self) -> String {
        if self.read_only {
            return "<access_scope>This is a read-only turn. Do not alter workspace files. Ask @orchestrator if a shared change is needed.</access_scope>\n".into();
        }
        if !self.has_restrictions() {
            return String::new();
        }
        let mut instructions = format!(
            "<access_scope>Write only where every nonempty allow list permits it. Persona writable paths: {:?}. Task writable paths: {:?}. Read-only paths override the allow lists: {:?}, {:?}.",
            self.member.writable_paths,
            self.task.writable_paths,
            self.member.read_only_paths,
            self.task.read_only_paths,
        );
        for scope in &self.inherited {
            use std::fmt::Write as _;
            let _ = write!(
                instructions,
                " Inherited writable paths: {:?}. Inherited read-only paths: {:?}.",
                scope.writable_paths, scope.read_only_paths,
            );
        }
        instructions.push_str(" Ask @orchestrator if a shared change is needed.</access_scope>\n");
        instructions
    }
}

fn glob(pattern: &str) -> Result<globset::Glob, ScopeViolation> {
    if pattern.contains(':')
        || pattern.chars().any(char::is_control)
        || pattern
            .split('/')
            .any(|part| matches!(part, "" | "." | ".."))
    {
        return Err(ScopeViolation::InvalidGlob(pattern.into()));
    }
    GlobBuilder::new(pattern)
        .literal_separator(true)
        .case_insensitive(cfg!(any(windows, target_os = "macos")))
        .build()
        .map_err(|_| ScopeViolation::InvalidGlob(pattern.into()))
}

fn compile<'a>(patterns: impl IntoIterator<Item = &'a String>) -> Result<GlobSet, ScopeViolation> {
    let mut builder = GlobSetBuilder::new();
    for pattern in patterns {
        builder.add(glob(pattern)?);
    }
    builder
        .build()
        .map_err(|error| ScopeViolation::InvalidGlob(error.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn workspace_globs_ignore_case_in_allow_and_deny_lists() {
        let scope = EffectiveAccessScope::resolve(
            &AccessScopeSpec {
                writable_paths: vec!["Web/**".into()],
                read_only_paths: vec!["WEB/private/**".into()],
                ..Default::default()
            },
            &AccessScopeSpec::default(),
        )
        .unwrap();
        assert!(scope.allows_write(Path::new("web/public.txt")).is_ok());
        assert!(scope.allows_write(Path::new("web/Private/readme")).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn windows_normalized_aliases_are_rejected_even_without_globs() {
        let scope = EffectiveAccessScope::default();
        for path in [
            "outer./file.txt",
            "outer /file.txt",
            "file.txt.",
            "file.txt ",
        ] {
            assert!(scope.allows_write(Path::new(path)).is_err(), "{path}");
        }
    }

    #[test]
    fn allow_lists_intersect_and_read_only_patterns_take_precedence() {
        let scope = EffectiveAccessScope::resolve(
            &AccessScopeSpec {
                writable_paths: vec!["web/**".into()],
                read_only_paths: vec!["web/src/private/**".into()],
                ..Default::default()
            },
            &AccessScopeSpec {
                writable_paths: vec!["web/src/**".into()],
                read_only_paths: vec!["web/src/types.ts".into()],
                ..Default::default()
            },
        )
        .unwrap();
        assert!(scope.allows_write(Path::new("web/src/public.ts")).is_ok());
        for path in [
            "web/index.html",
            "crates/main.rs",
            "web/src/private/hidden.ts",
            "web/src/types.ts",
        ] {
            assert!(scope.allows_write(Path::new(path)).is_err(), "{path}");
        }
    }
}
