use std::{
    collections::{HashMap, HashSet},
    ffi::OsStr,
    fs::{self, File},
    io::Read,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use mh_acp::worktree::{
    verify_managed_checkout,
    worker_git::{preview_checkout_state, preview_unmanaged_head},
};

use super::{ProbeTarget, Provenance};
use crate::AppState;

pub(super) async fn inspect(state: &AppState, id: &str, target: ProbeTarget) -> Provenance {
    let store = &state.switch.store;
    let Ok(mut session) = store.get_session(id) else {
        return Provenance::Unknown;
    };
    if let Some(parent) = session.side_chat_parent_id.as_deref() {
        let Ok(parent) = store.get_session(parent) else {
            return Provenance::Unknown;
        };
        session = parent;
    }
    let scopes = state.switch.supervisor.worker_scope_members(&session.id);
    let listener =
        tokio::task::spawn_blocking(move || listener(Path::new("/proc"), target, &scopes))
            .await
            .ok()
            .flatten();
    let Some(listener) = listener else {
        return Provenance::Unknown;
    };
    let integration = session.integration_wt_path.as_deref().and_then(canonical);
    let members = store.list_members(&session.id).unwrap_or_default();
    let member_paths = members.iter().filter_map(|member| {
        Some((
            Some(member.handle.as_str()),
            canonical(member.worktree_path.as_deref()?)?,
        ))
    });
    let registered = integration
        .iter()
        .map(|path| (None, path.clone()))
        .chain(member_paths)
        .filter(|(_, path)| listener.cwd.starts_with(path))
        .max_by_key(|(member, path)| (path.components().count(), member.is_none()));
    let Some((member, checkout)) = registered else {
        return Provenance::Outside {
            member: listener.member,
            commit: tokio::time::timeout(
                Duration::from_millis(350),
                preview_unmanaged_head(&listener.cwd),
            )
            .await
            .ok()
            .flatten(),
            checkout: listener.cwd.to_string_lossy().into_owned(),
        };
    };

    let member = listener.member.or_else(|| member.map(str::to_owned));
    let data = &state.switch.app_paths.data_dir;
    let root = state.switch.resolve_session_repo_root(&session).ok();
    let snapshot = match &root {
        Some(root) => match verify_managed_checkout(root, &checkout).await {
            Ok(verified) => {
                preview_checkout_state(&verified, data, listener.private_git.as_deref())
                    .await
                    .ok()
            }
            Err(_) => None,
        },
        None => None,
    };
    let Some((commit, dirty)) = snapshot else {
        return Provenance::Managed {
            member,
            checkout: checkout.to_string_lossy().into_owned(),
            commit: None,
            dirty: None,
            differs_from_integration: false,
        };
    };
    let differs_from_integration = match (root, integration) {
        (Some(root), Some(integration)) => match verify_managed_checkout(&root, &integration).await
        {
            Ok(verified) if verified.head() != commit => true,
            Ok(verified) if integration != checkout => {
                dirty == Some(true)
                    || preview_checkout_state(&verified, data, None)
                        .await
                        .is_ok_and(|(_, status)| status == Some(true))
            }
            _ => false,
        },
        _ => false,
    };
    Provenance::Managed {
        member,
        checkout: checkout.to_string_lossy().into_owned(),
        commit: Some(commit),
        dirty,
        differs_from_integration,
    }
}

fn canonical(path: &str) -> Option<PathBuf> {
    mh_core::normalize_path(Path::new(path)).ok()
}

#[derive(Debug, Eq, PartialEq)]
struct Listener {
    member: Option<String>,
    cwd: PathBuf,
    private_git: Option<PathBuf>,
}

fn listener(proc: &Path, target: ProbeTarget, scopes: &HashMap<u32, String>) -> Option<Listener> {
    let deadline = Instant::now() + Duration::from_millis(350);
    let inodes = match target {
        ProbeTarget::Connected(address) => listener_inodes(proc, address),
        ProbeTarget::Standalone(port) => {
            let v4 = listener_inodes(proc, SocketAddr::from((Ipv4Addr::LOCALHOST, port)));
            if v4.is_empty() {
                listener_inodes(proc, SocketAddr::from((Ipv6Addr::LOCALHOST, port)))
            } else {
                v4
            }
        }
    };
    if inodes.is_empty() {
        return None;
    }
    let mut result = None;
    for process in fs::read_dir(proc).ok()?.flatten() {
        if Instant::now() >= deadline {
            return None;
        }
        let name = process.file_name();
        let Some(pid) = name.to_str().and_then(|name| name.parse().ok()) else {
            continue;
        };
        let process = process.path();
        let Ok(fds) = fs::read_dir(process.join("fd")) else {
            continue;
        };
        for fd in fds.flatten() {
            if Instant::now() >= deadline {
                return None;
            }
            let fd = fd.path();
            let Ok(socket) = fs::read_link(&fd) else {
                continue;
            };
            if !inodes.contains(&socket) {
                continue;
            }
            let cwd = fs::read_link(process.join("cwd")).ok()?;
            let candidate = Listener {
                member: scope_member(proc, pid, scopes).cloned(),
                cwd: mh_core::normalize_path(&cwd).ok()?,
                private_git: private_git(&process.join("environ")),
            };
            if fs::read_link(fd).ok().as_ref() != Some(&socket) {
                return None;
            }
            if result
                .as_ref()
                .is_some_and(|previous| *previous != candidate)
            {
                return None;
            }
            result = Some(candidate);
            break;
        }
    }
    result
}

fn scope_member<'a>(
    proc: &Path,
    mut pid: u32,
    scopes: &'a HashMap<u32, String>,
) -> Option<&'a String> {
    if scopes.is_empty() {
        return None;
    }
    for _ in 0..64 {
        if let Some(member) = scopes.get(&pid) {
            return Some(member);
        }
        if pid <= 1 {
            return None;
        }
        let status = fs::read_to_string(proc.join(pid.to_string()).join("status")).ok()?;
        pid = status
            .lines()
            .find_map(|line| line.strip_prefix("PPid:"))?
            .trim()
            .parse()
            .ok()?;
    }
    None
}

fn private_git(environment: &Path) -> Option<PathBuf> {
    // Only consume the worker's Git directory hint. The broker verifies the
    // stage against the registered checkout before using its metadata.
    let mut bytes = Vec::new();
    File::open(environment)
        .ok()?
        .take(1024 * 1024)
        .read_to_end(&mut bytes)
        .ok()?;
    let entry = bytes
        .split_inclusive(|&byte| byte == 0)
        .find_map(|entry| entry.strip_suffix(&[0])?.strip_prefix(b"GIT_DIR="))?;
    let path = Path::new(OsStr::from_bytes(entry));
    path.is_absolute().then(|| path.to_owned())
}

fn listener_inodes(proc: &Path, address: SocketAddr) -> HashSet<PathBuf> {
    let mut best = None;
    let mut inodes = HashSet::new();
    for (table, ipv6) in [("net/tcp", false), ("net/tcp6", true)] {
        let Ok(table) = fs::read_to_string(proc.join(table)) else {
            continue;
        };
        for line in table.lines().skip(1) {
            let Some((rank, inode)) = socket_entry(line, address, ipv6) else {
                continue;
            };
            if best.is_none_or(|best| rank > best) {
                inodes.clear();
                best = Some(rank);
            }
            if Some(rank) == best {
                inodes.insert(PathBuf::from(format!("socket:[{inode}]")));
            }
        }
    }
    inodes
}

fn socket_entry(line: &str, address: SocketAddr, ipv6: bool) -> Option<(u8, u64)> {
    let mut columns = line.split_ascii_whitespace();
    let (ip, port) = columns.nth(1)?.split_once(':')?;
    if u16::from_str_radix(port, 16).ok()? != address.port() || columns.nth(1)? != "0A" {
        return None;
    }
    let ip = parse_address(ip, ipv6)?;
    let rank = match (address.ip(), ip) {
        (requested, bound) if requested == bound => 3,
        (IpAddr::V4(requested), IpAddr::V6(bound)) if bound.to_ipv4_mapped() == Some(requested) => {
            3
        }
        (IpAddr::V4(_), IpAddr::V4(bound)) if bound.is_unspecified() => 2,
        (IpAddr::V6(_), IpAddr::V6(bound)) if bound.is_unspecified() => 2,
        (IpAddr::V4(_), IpAddr::V6(bound)) if bound.is_unspecified() => 1,
        _ => return None,
    };
    let inode = columns.nth(5)?.parse().ok()?;
    Some((rank, inode))
}

fn parse_address(value: &str, ipv6: bool) -> Option<IpAddr> {
    let parse = |word| u32::from_str_radix(word, 16).ok().map(u32::to_ne_bytes);
    if ipv6 && value.len() == 32 && value.is_ascii() {
        let mut bytes = [0; 16];
        for index in 0..4 {
            bytes[index * 4..index * 4 + 4]
                .copy_from_slice(&parse(&value[index * 8..index * 8 + 8])?);
        }
        Some(Ipv6Addr::from(bytes).into())
    } else if !ipv6 && value.len() == 8 {
        Some(Ipv4Addr::from(parse(value)?).into())
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;

    use super::*;

    #[test]
    fn identifies_loopback_socket_owners_and_rejects_ambiguous_listeners() {
        let proc = tempfile::tempdir().unwrap();
        let root = proc.path();
        fs::create_dir(root.join("net")).unwrap();
        let entry =
            |ip, state, inode| format!("0: {ip}:1234 0:0 {state} 0:0 0:0 0 1000 0 {inode}\n");
        let ipv4 = |address: Ipv4Addr| format!("{:08X}", u32::from_ne_bytes(address.octets()));
        let loopback = ipv4(Ipv4Addr::LOCALHOST);
        let other = ipv4(Ipv4Addr::new(127, 0, 0, 2));
        fs::write(
            root.join("net/tcp"),
            format!(
                "local_address\n{}{}{}",
                entry(&loopback, "0A", 42),
                entry(&loopback, "01", 99),
                entry(&other, "0A", 98),
            ),
        )
        .unwrap();
        let ipv6 = Ipv6Addr::LOCALHOST
            .octets()
            .as_chunks::<4>()
            .0
            .iter()
            .map(|word| format!("{:08X}", u32::from_ne_bytes(*word)))
            .collect::<String>();
        fs::write(
            root.join("net/tcp6"),
            format!("local_address\n{}", entry(&ipv6, "0A", 43)),
        )
        .unwrap();

        let add_process = |pid: &str, fd: &str| {
            let process = root.join(pid);
            let cwd = process.join("demo");
            fs::create_dir_all(process.join("fd")).unwrap();
            fs::create_dir(&cwd).unwrap();
            symlink(fd, process.join("fd/10")).unwrap();
            symlink(&cwd, process.join("cwd")).unwrap();
            fs::write(
                process.join("environ"),
                b"OTHER=ignored\0GIT_DIR=/worker/private\0",
            )
            .unwrap();
            mh_core::normalize_path(&cwd).unwrap()
        };
        let scopes = HashMap::from([(10, "claude".into())]);
        let first = add_process("4", "socket:[42]");
        fs::write(root.join("4/status"), "Name: preview\nPPid:\t10\n").unwrap();
        let second = add_process("2", "socket:[43]");
        let v4 = SocketAddr::from((Ipv4Addr::LOCALHOST, 0x1234));
        let v6 = SocketAddr::from((Ipv6Addr::LOCALHOST, 0x1234));
        let owned = listener(root, ProbeTarget::Connected(v4), &scopes).unwrap();
        assert_eq!(owned.cwd, first);
        assert_eq!(owned.member.as_deref(), Some("claude"));
        assert_eq!(owned.private_git, Some(PathBuf::from("/worker/private")));
        assert_eq!(
            listener(root, ProbeTarget::Connected(v6), &scopes)
                .unwrap()
                .cwd,
            second
        );
        add_process("3", "socket:[42]");
        assert!(listener(root, ProbeTarget::Connected(v4), &scopes).is_none());
    }
}
