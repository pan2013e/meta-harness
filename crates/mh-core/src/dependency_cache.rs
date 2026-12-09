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

pub struct DependencyCache {
    pub directory: &'static str,
    pub environment: &'static [&'static str],
    pub verified_by_default: bool,
}

impl DependencyCache {
    pub fn share_for_checkout(&self, allow_unverified: bool, has_uv_lock: bool) -> bool {
        allow_unverified || (self.verified_by_default && (self.directory != "uv" || has_uv_lock))
    }
}

pub const DEPENDENCY_CACHES: &[DependencyCache] = &[
    DependencyCache {
        directory: "npm",
        environment: &["npm_config_cache", "NPM_CONFIG_CACHE"],
        verified_by_default: true,
    },
    DependencyCache {
        directory: "pnpm",
        environment: &["npm_config_store_dir", "NPM_CONFIG_STORE_DIR"],
        verified_by_default: true,
    },
    DependencyCache {
        directory: "yarn",
        environment: &["YARN_CACHE_FOLDER"],
        verified_by_default: true,
    },
    DependencyCache {
        directory: "bun",
        environment: &["BUN_INSTALL_CACHE_DIR"],
        verified_by_default: true,
    },
    DependencyCache {
        directory: "uv",
        environment: &["UV_CACHE_DIR"],
        verified_by_default: true,
    },
    DependencyCache {
        directory: "go",
        environment: &["GOMODCACHE"],
        verified_by_default: true,
    },
    DependencyCache {
        directory: "pip",
        environment: &["PIP_CACHE_DIR"],
        verified_by_default: false,
    },
    DependencyCache {
        directory: "nuget",
        environment: &["NUGET_PACKAGES"],
        verified_by_default: false,
    },
    DependencyCache {
        directory: "bundler",
        environment: &["BUNDLE_USER_CACHE"],
        verified_by_default: false,
    },
];

pub fn seed_directory_suggestions(root: &Path) -> Vec<&'static str> {
    [
        ("Cargo.lock", "target"),
        ("package-lock.json", "node_modules"),
        ("pnpm-lock.yaml", "node_modules"),
        ("yarn.lock", "node_modules"),
        ("bun.lock", "node_modules"),
        ("build.gradle", "build"),
        ("build.gradle.kts", "build"),
        ("pom.xml", "target"),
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
