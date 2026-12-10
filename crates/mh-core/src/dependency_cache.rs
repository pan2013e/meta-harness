use std::{fs::File, io, path::Path};

/// Root directories commonly used for regenerable build products. Git still
/// decides which entries in these directories are ignored.
pub const BUILD_OUTPUT_DIRS: &[&str] = &[
    "target",
    "node_modules",
    "build",
    "dist",
    ".gradle",
    "bin",
    "obj",
    ".venv",
    "web/node_modules",
    "web/dist",
];

pub fn open_shared_cache_lock(data: &Path) -> io::Result<File> {
    let root = data.join("worker-caches");
    crate::scoped_file::create_dir_all(&root)?;
    crate::scoped_file::open_private_lock_file(&root.join("shared-cache-lock"))
}

/// Link Cargo's download directories and lock files into a private Cargo
/// home without exposing credentials or user configuration to other workers.
#[cfg(unix)]
pub fn connect_cargo_cache(home: &Path, shared: &Path) -> io::Result<()> {
    use crate::scoped_file;

    for name in ["registry", "git"] {
        let link = home.join(name);
        let destination = shared.join(name);
        match scoped_file::read_link(&link) {
            Ok(target) if target == destination => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                scoped_file::symlink_to_absolute_path(&destination, &link)?;
            }
            Ok(_) => return Err(io::Error::other("Unexpected Cargo cache destination.")),
            Err(error) => return Err(error),
        }
    }
    for name in [".package-cache", ".package-cache-mutate"] {
        let destination = shared.join(name);
        let source = scoped_file::open_private_lock_file(&destination)?;
        let path = home.join(name);
        match scoped_file::open_read(&path) {
            Ok(existing)
                if scoped_file::file_identity(&existing)?
                    == scoped_file::file_identity(&source)? => {}
            Ok(_) => return Err(io::Error::other("Unexpected Cargo cache lock.")),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                scoped_file::hard_link(&destination, &path)?
            }
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

pub struct DependencyCache {
    pub directory: &'static str,
    pub environment: &'static [&'static str],
    pub lockfiles: &'static [&'static str],
}

impl DependencyCache {
    pub fn share_for_checkout(&self, allow_unverified: bool, checkout: &Path) -> bool {
        allow_unverified
            || self
                .lockfiles
                .iter()
                .any(|lock| crate::scoped_file::open_read(&checkout.join(lock)).is_ok())
    }
}

pub const DEPENDENCY_CACHES: &[DependencyCache] = &[
    DependencyCache {
        directory: "npm",
        environment: &["npm_config_cache", "NPM_CONFIG_CACHE"],
        lockfiles: &[
            "package-lock.json",
            "npm-shrinkwrap.json",
            "web/package-lock.json",
        ],
    },
    DependencyCache {
        directory: "pnpm",
        environment: &["PNPM_CONFIG_STORE_DIR"],
        lockfiles: &["pnpm-lock.yaml"],
    },
    DependencyCache {
        directory: "yarn",
        environment: &["YARN_CACHE_FOLDER"],
        lockfiles: &["yarn.lock"],
    },
    DependencyCache {
        directory: "bun",
        environment: &["BUN_INSTALL_CACHE_DIR"],
        lockfiles: &["bun.lock", "bun.lockb"],
    },
    DependencyCache {
        directory: "uv",
        environment: &["UV_CACHE_DIR"],
        lockfiles: &["uv.lock"],
    },
    DependencyCache {
        directory: "go",
        environment: &["GOMODCACHE"],
        lockfiles: &["go.sum", "go.work.sum"],
    },
    DependencyCache {
        directory: "pip",
        environment: &["PIP_CACHE_DIR"],
        lockfiles: &[],
    },
    DependencyCache {
        directory: "nuget",
        environment: &["NUGET_PACKAGES"],
        lockfiles: &[],
    },
    DependencyCache {
        directory: "bundler",
        environment: &["BUNDLE_USER_CACHE"],
        lockfiles: &[],
    },
];

pub const COMPILED_CACHE_DIRS: &[&str] = &["go-build", "ccache"];
pub const UNVERIFIED_JVM_CACHE_DIRS: &[&str] = &["gradle-dependencies", "maven-repository"];

/// Only dependency folders are shared. Build state and user settings remain
/// under the worker's private cache.
#[cfg(unix)]
pub fn connect_jvm_cache(home: &Path, shared: &Path) -> io::Result<()> {
    use crate::scoped_file;

    let destination = shared.join("gradle-dependencies");
    scoped_file::create_dir_all(&destination)?;
    let link = home.join("gradle/caches/modules-2");
    match scoped_file::read_link(&link) {
        Ok(target) if target == destination => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            scoped_file::symlink_to_absolute_path(&destination, &link)?;
        }
        Ok(_) => return Err(io::Error::other("Unexpected Gradle cache destination.")),
        Err(error) => return Err(error),
    }
    Ok(())
}

pub fn seed_directory_suggestions(root: &Path) -> Vec<&'static str> {
    [
        ("Cargo.lock", "target"),
        ("package-lock.json", "node_modules"),
        ("npm-shrinkwrap.json", "node_modules"),
        ("web/package-lock.json", "web/node_modules"),
        ("pnpm-lock.yaml", "node_modules"),
        ("yarn.lock", "node_modules"),
        ("bun.lock", "node_modules"),
        ("build.gradle", "build"),
        ("build.gradle.kts", "build"),
        ("pom.xml", "target"),
        ("Directory.Build.props", "obj"),
        ("CMakeLists.txt", "build"),
    ]
    .into_iter()
    .filter_map(|(manifest, directory)| root.join(manifest).is_file().then_some(directory))
    .fold(Vec::new(), |mut suggestions, directory| {
        if !suggestions.contains(&directory) {
            suggestions.push(directory);
        }
        suggestions
    })
}
