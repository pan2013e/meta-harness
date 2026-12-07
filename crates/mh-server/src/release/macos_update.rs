use std::{
    fs::File,
    io::{self, Read, Seek, Write},
    path::Path,
};

use ring::digest::{self, SHA256};
use semver::Version;

use super::{Asset, GithubRelease, ReleaseError, Result};

const PREFIX: &str = "meta-harness-update-macos-arm64-";
const MAX_IMAGE_SIZE: u64 = 512 * 1024 * 1024;
const MAX_WINDOW_LOG: u32 = 30;

#[derive(Clone, Copy)]
struct Image {
    size: u64,
    digest: [u8; 32],
}

struct Delta {
    asset: Asset,
    base_digest: [u8; 32],
}

fn archives(release: &GithubRelease, current: &Version) -> Option<(Asset, Image, Option<Delta>)> {
    let mut full = release.assets.iter().filter_map(|asset| {
        let descriptor = asset
            .name
            .strip_prefix(PREFIX)?
            .strip_prefix("full-")?
            .strip_suffix(".zst")?;
        let (size, sha) = descriptor.split_once('-')?;
        let size = size.parse().ok()?;
        if !(1..=MAX_IMAGE_SIZE).contains(&size) {
            return None;
        }
        let digest = hex::decode(sha).ok()?.try_into().ok()?;
        Some((asset.verified(&release.tag_name)?, Image { size, digest }))
    });
    let (full, image) = {
        let archive = full.next()?;
        if full.next().is_some() {
            return None;
        }
        archive
    };
    let prefix = format!("{PREFIX}from-{current}-");
    let delta = release.assets.iter().find_map(|asset| {
        let base_digest = asset.name.strip_prefix(&prefix)?.strip_suffix(".zst")?;
        let base_digest = hex::decode(base_digest).ok()?.try_into().ok()?;
        let asset = asset.verified(&release.tag_name)?;
        (asset.size <= full.size * 4 / 5).then_some(Delta { asset, base_digest })
    });
    Some((full, image, delta))
}

fn open_base(path: &Path, expected: &[u8; 32]) -> Result<File> {
    let mut file = mh_core::scoped_file::open_read_pinned(path)?;
    let mut reader = (&mut file).take(MAX_IMAGE_SIZE + 1);
    let mut digest = digest::Context::new(&SHA256);
    let mut length = 0;
    let mut bytes = [0; 64 * 1024];
    loop {
        let read = reader.read(&mut bytes)?;
        if read == 0 {
            break;
        }
        digest.update(&bytes[..read]);
        length += read as u64;
    }
    if !(1..=MAX_IMAGE_SIZE).contains(&length) || digest.finish().as_ref() != expected {
        return Err(ReleaseError::Invalid(
            "Cached macOS installer differs from the delta base.".into(),
        ));
    }
    file.rewind()?;
    Ok(file)
}

fn reconstruct(
    archive: impl io::BufRead,
    base: Option<File>,
    image: Image,
    destination: &Path,
) -> Result<()> {
    let mut prefix = Vec::new();
    if let Some(base) = base {
        base.take(MAX_IMAGE_SIZE + 1).read_to_end(&mut prefix)?;
        if prefix.len() as u64 > MAX_IMAGE_SIZE {
            return Err(ReleaseError::Invalid(
                "Cached macOS installer exceeds the size limit.".into(),
            ));
        }
    }
    let mut decoder = zstd::stream::read::Decoder::with_ref_prefix(archive, &prefix)?;
    decoder.window_log_max(MAX_WINDOW_LOG)?;
    let mut decoded = decoder.take(image.size + 1);
    let parent = destination
        .parent()
        .ok_or_else(|| io::Error::other("Missing installer directory"))?;
    let mut staged = tempfile::NamedTempFile::new_in(parent)?;
    let mut hash = digest::Context::new(&SHA256);
    let mut size = 0;
    let mut bytes = [0; 64 * 1024];
    loop {
        let read = decoded.read(&mut bytes)?;
        if read == 0 {
            break;
        }
        hash.update(&bytes[..read]);
        staged.write_all(&bytes[..read])?;
        size += read as u64;
    }
    if size != image.size || hash.finish().as_ref() != image.digest {
        return Err(ReleaseError::Invalid(
            "The reconstructed macOS installer failed SHA-256 verification.".into(),
        ));
    }
    staged.as_file().sync_all()?;
    staged
        .persist_noclobber(destination)
        .map_err(|error| error.error)?;
    Ok(())
}

fn remember(installer: &Path, cache: &Path) -> Result<()> {
    let parent = cache
        .parent()
        .ok_or_else(|| io::Error::other("Missing update cache directory"))?;
    mh_core::scoped_file::create_dir_all(parent)?;
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    io::copy(&mut mh_core::scoped_file::open_read(installer)?, &mut temp)?;
    temp.as_file().sync_all()?;
    let temp = temp.into_temp_path();
    mh_core::scoped_file::rename(&temp, cache)?;
    Ok(())
}

#[cfg(target_os = "macos")]
async fn download_image(
    http: &reqwest::Client,
    asset: &Asset,
    base: Option<File>,
    image: Image,
    destination: &Path,
    timeout: std::time::Duration,
) -> Result<()> {
    let scratch = tempfile::tempdir()?;
    let path = scratch.path().join("update.zst");
    super::download(http, asset, &path, timeout).await?;
    let destination = destination.to_path_buf();
    tokio::task::spawn_blocking(move || {
        let _scratch = scratch;
        reconstruct(
            io::BufReader::new(File::open(path)?),
            base,
            image,
            &destination,
        )
    })
    .await
    .map_err(io::Error::other)?
}

#[cfg(target_os = "macos")]
pub(super) async fn stage(
    http: &reqwest::Client,
    release: &GithubRelease,
    current: &Version,
    destination: &Path,
) -> bool {
    let Some((full, image, delta)) = archives(release, current) else {
        return false;
    };
    let cache = dirs::cache_dir()
        .and_then(|dir| mh_core::normalize_for_create(&dir).ok())
        .map(|dir| dir.join("meta-harness").join("desktop-update-base.dmg"));
    let mut restored = false;
    if let (Some(delta), Some(cache)) = (delta, cache.as_ref()) {
        let cache = cache.clone();
        let expected = delta.base_digest;
        if let Ok(Ok(base)) =
            tokio::task::spawn_blocking(move || open_base(&cache, &expected)).await
        {
            restored = download_image(
                http,
                &delta.asset,
                Some(base),
                image,
                destination,
                std::time::Duration::from_secs(120),
            )
            .await
            .is_ok();
        }
    }
    if !restored {
        restored = download_image(
            http,
            &full,
            None,
            image,
            destination,
            super::DOWNLOAD_TIMEOUT,
        )
        .await
        .is_ok();
    }
    if restored && let Some(cache) = cache {
        let installer = destination.to_path_buf();
        // Cache failures never prevent opening the verified installer.
        let _ = tokio::task::spawn_blocking(move || remember(&installer, &cache)).await;
    }
    restored
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::release::GithubAsset;
    use std::{fs, io::Cursor};

    fn image(bytes: &[u8]) -> Image {
        Image {
            size: bytes.len() as u64,
            digest: digest::digest(&SHA256, bytes).as_ref().try_into().unwrap(),
        }
    }

    fn asset(name: String, size: u64) -> GithubAsset {
        GithubAsset {
            name,
            size,
            state: "uploaded".into(),
            digest: Some(format!("sha256:{}", "a0".repeat(32))),
        }
    }

    #[test]
    fn selects_only_bounded_verified_archives_and_a_smaller_delta_for_the_installed_version() {
        let sha = "ab".repeat(32);
        let from = Version::parse("1.3.0").unwrap();
        let mut release = GithubRelease {
            tag_name: "v1.4.0".into(),
            draft: false,
            prerelease: false,
            assets: vec![
                asset(format!("{PREFIX}full-10000-{sha}.zst"), 1000),
                asset(format!("{PREFIX}from-1.2.1-{sha}.zst"), 20),
                asset(format!("{PREFIX}from-1.3.0-{sha}.zst"), 810),
            ],
        };
        assert!(archives(&release, &from).unwrap().2.is_none());
        release.assets[2].size = 700;
        let (_, target, delta) = archives(&release, &from).unwrap();
        assert_eq!(target.size, 10000);
        let delta = delta.unwrap();
        assert_eq!(delta.base_digest, [0xab; 32]);
        assert_eq!(delta.asset.size, 700);
        assert!(delta.asset.url.contains("/v1.4.0/"));
        release.assets[0].name = format!("{PREFIX}full-{}-{sha}.zst", MAX_IMAGE_SIZE + 1);
        assert!(archives(&release, &from).is_none());
        release.assets[0].name = format!("{PREFIX}full-10000-{sha}.zst");
        release.assets[0].digest = None;
        assert!(archives(&release, &from).is_none());
    }

    #[test]
    fn reconstructs_both_archives_and_rejects_a_wrong_base_or_output() {
        let folder = tempfile::tempdir().unwrap();
        let base = b"Old installer".repeat(400);
        let mut updated = base.clone();
        updated.extend(b"first update");
        let path = mh_core::normalize_path(folder.path()).unwrap();
        let cached = path.join("base.dmg");
        let installer = path.join("next.dmg");
        fs::write(&cached, &base).unwrap();

        let mut writer =
            zstd::stream::write::Encoder::with_ref_prefix(Vec::new(), 3, &base).unwrap();
        writer.write_all(&updated).unwrap();
        let patch = writer.finish().unwrap();
        assert!(open_base(&cached, &image(&updated).digest).is_err());
        let reference = open_base(&cached, &image(&base).digest).unwrap();
        assert!(
            reconstruct(
                Cursor::new(&patch),
                Some(reference),
                image(&base),
                &installer
            )
            .is_err()
        );
        assert!(!installer.exists());
        let reference = open_base(&cached, &image(&base).digest).unwrap();
        reconstruct(
            Cursor::new(&patch),
            Some(reference),
            image(&updated),
            &installer,
        )
        .unwrap();
        assert_eq!(fs::read(&installer).unwrap(), updated);

        let full = zstd::stream::encode_all(Cursor::new(&updated), 3).unwrap();
        let fallback = path.join("fallback.dmg");
        let mut wrong = image(&updated);
        wrong.digest[0] ^= 1;
        assert!(reconstruct(Cursor::new(&full), None, wrong, &fallback).is_err());
        assert!(!fallback.exists());
        reconstruct(Cursor::new(&full), None, image(&updated), &fallback).unwrap();
        assert_eq!(fs::read(&fallback).unwrap(), updated);

        let cache = path.join("cache").join("base.dmg");
        remember(&fallback, &cache).unwrap();
        assert!(open_base(&cache, &image(&updated).digest).is_ok());
        remember(&cached, &cache).unwrap();
        assert!(open_base(&cache, &image(&base).digest).is_ok());
    }
}
