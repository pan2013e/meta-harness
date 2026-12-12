//! A Docker session member keeps its signal domain when an ACP process hibernates.
//! Only the backend holds the launch socket. A separate subreaper owns the launcher
//! and any detached descendants so closing the scope still tears down the whole tree.
use std::{
    collections::HashSet,
    ffi::{OsStr, OsString},
    fs,
    io::{self, Write},
    os::{
        fd::{AsRawFd, FromRawFd, OwnedFd, RawFd},
        unix::{
            net::UnixStream as StdStream,
            process::{CommandExt, ExitStatusExt},
        },
    },
    path::{Path, PathBuf},
    process::{Child, Stdio},
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

use serde::{Deserialize, Serialize};
use tokio::{
    io::{AsyncRead, AsyncReadExt, Interest},
    net::UnixStream,
    sync::watch,
};

const MAX_LAUNCH: usize = 128 * 1024;
const MAX_LAUNCH_ERROR: usize = 4096;
const FD_COUNT: usize = 4;

#[derive(Serialize, Deserialize)]
struct Launch {
    program: OsString,
    args: Vec<String>,
    cwd: OsString,
    env: Vec<(String, String)>,
    #[serde(default)]
    fs_isolation: Option<crate::FsIsolationPolicy>,
}

#[doc(hidden)]
pub struct WorkerScope {
    control: OwnedFd,
    stages: Arc<Mutex<HashSet<PathBuf>>>,
    completed: watch::Receiver<bool>,
    startup: watch::Receiver<Option<Result<(), String>>>,
    pid: u32,
}

#[doc(hidden)]
pub struct ScopedWorker {
    pub(crate) lifetime: Arc<UnixStream>,
    exit: [u8; 4],
    received: usize,
}

impl ScopedWorker {
    pub(crate) fn alive(&self) -> bool {
        !exit_ready(&self.lifetime)
    }

    pub fn stop(&self) {
        // SAFETY: the backend owns this socket. Closing its write half requests that the
        // launcher stop this foreground worker while keeping its detached services.
        unsafe {
            libc::shutdown(self.lifetime.as_raw_fd(), libc::SHUT_WR);
        }
    }

    pub async fn wait(&mut self) -> io::Result<i32> {
        while self.received < self.exit.len() {
            self.lifetime.readable().await?;
            match self.lifetime.try_read(&mut self.exit[self.received..]) {
                Ok(0) => return Err(io::Error::from(io::ErrorKind::UnexpectedEof)),
                Ok(count) => self.received += count,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
                Err(error) => return Err(error),
            }
        }
        Ok(i32::from_ne_bytes(self.exit))
    }
}

impl Drop for ScopedWorker {
    fn drop(&mut self) {
        self.stop();
    }
}

pub(crate) async fn worker_exited(control: &UnixStream) {
    while control.readable().await.is_ok() && !exit_ready(control) {}
}

fn exit_ready(control: &UnixStream) -> bool {
    // Peek so liveness checks and the ACP reader leave the exit status for wait().
    !control
        .try_io(Interest::READABLE, || peek(control.as_raw_fd()))
        .is_err_and(|error| error.kind() == io::ErrorKind::WouldBlock)
}

#[doc(hidden)]
pub struct ScopedIo {
    pub child: ScopedWorker,
    pub stdin: UnixStream,
    pub stdout: UnixStream,
    pub stderr: UnixStream,
}

impl WorkerScope {
    pub fn start(executable: &std::path::Path) -> io::Result<Self> {
        let (backend, launcher) = packet_pair()?;
        let mut command = tokio::process::Command::new(executable);
        command
            .arg("worker-scope")
            .stdin(Stdio::from(launcher))
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .process_group(0);
        // The control socket's EOF is the shutdown signal. SIGKILL on the supervisor
        // would prevent it from collecting detached descendants.
        let mut child = command.spawn()?;
        let pid = child
            .id()
            .ok_or_else(|| io::Error::other("Missing worker scope PID."))?;
        let mut readiness = child.stdout.take().expect("piped worker scope stdout");
        let stages = Arc::new(Mutex::new(HashSet::<PathBuf>::new()));
        let cleanup = Arc::clone(&stages);
        let (exit, completed) = watch::channel(false);
        let (ready, startup) = watch::channel(None);
        tokio::spawn(async move {
            let response = match tokio::time::timeout(
                Duration::from_secs(10),
                read_launch_response(&mut readiness),
            )
            .await
            {
                Ok(result) => {
                    result.map_err(|error| format!("Worker scope startup failed: {error}"))
                }
                Err(_) => Err("Worker scope startup timed out".into()),
            };
            let failed_to_start = response.is_err();
            ready.send_replace(Some(response));
            drop(readiness);
            if let Ok(status) = child.wait().await {
                let stages = {
                    let mut stages = cleanup.lock().unwrap_or_else(PoisonError::into_inner);
                    std::mem::take(&mut *stages)
                };
                let _ = tokio::task::spawn_blocking(move || {
                    for stage in stages {
                        if let Err(error) = crate::worktree::worker_git::cleanup_inactive_stage(&stage) {
                            tracing::warn!(%error, "Could not clean up a completed worker Git stage");
                        }
                    }
                }).await;
                // The backend sends no launch requests before the ready response, so a
                // launcher that failed startup cannot leave a foreground or detached worker.
                if status.success() || failed_to_start {
                    exit.send_replace(true);
                }
            }
        });
        Ok(Self {
            control: backend,
            stages,
            completed,
            startup,
            pid,
        })
    }

    pub(crate) fn pid(&self) -> u32 {
        self.pid
    }

    pub(crate) fn close(&self) {
        // SAFETY: This is the owned control socket. Shutdown sends EOF to the
        // subreaper launcher even when another task still owns a scope handle.
        unsafe { libc::shutdown(self.control.as_raw_fd(), libc::SHUT_RDWR) };
    }

    pub(crate) fn exited(&self) -> bool {
        *self.completed.borrow()
    }

    pub(crate) fn exit_signal(&self) -> watch::Receiver<bool> {
        self.completed.clone()
    }

    pub(crate) async fn wait_for_exit(&self) -> io::Result<()> {
        self.completed
            .clone()
            .wait_for(|exited| *exited)
            .await
            .map(|_| ())
            .map_err(|_| io::Error::other("Worker scope cleanup could not be verified"))
    }

    pub(crate) fn alive(&self) -> bool {
        !self.startup.borrow().as_ref().is_some_and(Result::is_err)
            && peek(self.control.as_raw_fd())
                .is_err_and(|error| error.kind() == io::ErrorKind::WouldBlock)
    }

    async fn wait_for_startup(&self) -> io::Result<()> {
        let mut startup = self.startup.clone();
        let response = startup
            .wait_for(Option::is_some)
            .await
            .map_err(|_| io::Error::other("Worker scope exited without a startup response"))?;
        match response.as_ref().expect("completed worker startup") {
            Ok(()) => Ok(()),
            Err(error) => Err(io::Error::other(error.clone())),
        }
    }

    pub async fn spawn(
        &self,
        program: &OsStr,
        args: Vec<String>,
        cwd: PathBuf,
        extra_env: &[(String, String)],
    ) -> io::Result<ScopedIo> {
        self.spawn_with_policy(program, args, cwd, extra_env, None)
            .await
    }

    pub async fn spawn_with_policy(
        &self,
        program: &OsStr,
        args: Vec<String>,
        cwd: PathBuf,
        extra_env: &[(String, String)],
        fs_isolation: Option<&crate::FsIsolationPolicy>,
    ) -> io::Result<ScopedIo> {
        self.wait_for_startup().await?;
        let cache_lock = if let Some(policy) =
            fs_isolation.filter(|policy| policy.shared_tool_cache.is_some())
        {
            let data = mh_core::normalize_path(&policy.data_dir)?;
            let lock = mh_core::dependency_cache::open_shared_cache_lock(&data)?;
            lock.try_lock_shared().map_err(io::Error::from)?;
            Some(lock)
        } else {
            None
        };
        let (stdin, child_in) = stream_pair()?;
        let (stdout, child_out) = stream_pair()?;
        let (stderr, child_err) = stream_pair()?;
        let (mut lifetime, child_life) = stream_pair()?;
        // The launcher inherits the server's environment. Send only per-launch overrides.
        let mut env = mh_core::outbound_proxy::environment();
        env.extend_from_slice(extra_env);
        let packet = serde_json::to_vec(&Launch {
            program: program.into(),
            args,
            cwd: cwd.into_os_string(),
            env,
            fs_isolation: fs_isolation.cloned(),
        })?;
        if let Some(git) = fs_isolation.and_then(|policy| policy.worker_git.as_ref()) {
            self.stages
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .extend(git.stage_roots());
        }
        let mut descriptors = vec![
            child_in.as_raw_fd(),
            child_out.as_raw_fd(),
            child_err.as_raw_fd(),
            child_life.as_raw_fd(),
        ];
        descriptors.extend(cache_lock.as_ref().map(AsRawFd::as_raw_fd));
        send_launch(self.control.as_raw_fd(), &packet, &descriptors)?;
        drop(cache_lock);
        drop((child_in, child_out, child_err, child_life));
        tokio::time::timeout(Duration::from_secs(10), read_launch_response(&mut lifetime))
            .await??;
        Ok(ScopedIo {
            child: ScopedWorker {
                lifetime: Arc::new(lifetime),
                exit: [0; 4],
                received: 0,
            },
            stdin,
            stdout,
            stderr,
        })
    }
}

async fn read_launch_response(reader: &mut (impl AsyncRead + Unpin)) -> io::Result<()> {
    match reader.read_u8().await? {
        1 => Ok(()),
        0 => {
            let mut details = Vec::new();
            reader
                .take(MAX_LAUNCH_ERROR as u64)
                .read_to_end(&mut details)
                .await?;
            Err(io::Error::other(
                String::from_utf8_lossy(&details).into_owned(),
            ))
        }
        _ => Err(io::Error::other("Invalid scoped worker launch response")),
    }
}

fn peek(socket: RawFd) -> io::Result<()> {
    let mut byte = 0_u8;
    // SAFETY: recv writes at most one byte to the live stack buffer.
    let result = unsafe {
        libc::recv(
            socket,
            (&raw mut byte).cast(),
            1,
            libc::MSG_PEEK | libc::MSG_DONTWAIT,
        )
    };
    if result < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn stream_pair() -> io::Result<(UnixStream, OwnedFd)> {
    let (parent, child) = StdStream::pair()?;
    parent.set_nonblocking(true)?;
    Ok((UnixStream::from_std(parent)?, child.into()))
}

fn packet_pair() -> io::Result<(OwnedFd, OwnedFd)> {
    let mut pair = [-1; 2];
    // SAFETY: socketpair initializes both descriptors on success.
    if unsafe {
        libc::socketpair(
            libc::AF_UNIX,
            libc::SOCK_SEQPACKET | libc::SOCK_CLOEXEC,
            0,
            pair.as_mut_ptr(),
        )
    } < 0
    {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: each successful result is a distinct owned socket.
    Ok(unsafe { (OwnedFd::from_raw_fd(pair[0]), OwnedFd::from_raw_fd(pair[1])) })
}

fn send_launch(socket: RawFd, packet: &[u8], files: &[RawFd]) -> io::Result<()> {
    if packet.len() > MAX_LAUNCH || !(FD_COUNT..=FD_COUNT + 1).contains(&files.len()) {
        return Err(io::Error::other("ACP launch settings are too large"));
    }
    let mut iov = libc::iovec {
        iov_base: packet.as_ptr().cast_mut().cast(),
        iov_len: packet.len(),
    };
    // A word-aligned control buffer is required for cmsghdr and the descriptor array.
    let mut ancillary = [0_usize; 16];
    // SAFETY: zero is valid for the unused msghdr fields; the iovec and control buffer
    // remain live through sendmsg. The computed cmsg length fits the aligned buffer.
    let sent = unsafe {
        let mut msg: libc::msghdr = std::mem::zeroed();
        msg.msg_iov = &raw mut iov;
        msg.msg_iovlen = 1;
        msg.msg_control = ancillary.as_mut_ptr().cast();
        let bytes = std::mem::size_of_val(files) as u32;
        msg.msg_controllen = libc::CMSG_SPACE(bytes) as usize;
        let header = libc::CMSG_FIRSTHDR(&msg);
        (*header).cmsg_level = libc::SOL_SOCKET;
        (*header).cmsg_type = libc::SCM_RIGHTS;
        (*header).cmsg_len = libc::CMSG_LEN(bytes) as usize;
        std::ptr::copy_nonoverlapping(files.as_ptr(), libc::CMSG_DATA(header).cast(), files.len());
        libc::sendmsg(socket, &msg, libc::MSG_NOSIGNAL | libc::MSG_DONTWAIT)
    };
    if sent == packet.len() as isize {
        Ok(())
    } else if sent < 0 {
        Err(io::Error::last_os_error())
    } else {
        Err(io::Error::other("Incomplete ACP launch request"))
    }
}

fn receive_packet(socket: RawFd) -> io::Result<Option<(Vec<u8>, Vec<OwnedFd>)>> {
    let mut packet = vec![0; MAX_LAUNCH];
    let mut ancillary = [0_usize; 16];
    let mut iov = libc::iovec {
        iov_base: packet.as_mut_ptr().cast(),
        iov_len: packet.len(),
    };
    // SAFETY: recvmsg writes at most the declared capacities and marks received fds CLOEXEC.
    let (count, flags, files) = unsafe {
        let mut msg: libc::msghdr = std::mem::zeroed();
        msg.msg_iov = &raw mut iov;
        msg.msg_iovlen = 1;
        msg.msg_control = ancillary.as_mut_ptr().cast();
        msg.msg_controllen = std::mem::size_of_val(&ancillary);
        let count = libc::recvmsg(socket, &raw mut msg, libc::MSG_CMSG_CLOEXEC);
        if count < 0 {
            return Err(io::Error::last_os_error());
        }
        let mut files = Vec::new();
        let mut header = libc::CMSG_FIRSTHDR(&msg);
        while !header.is_null() {
            if (*header).cmsg_level == libc::SOL_SOCKET && (*header).cmsg_type == libc::SCM_RIGHTS {
                // A kernel-provided SCM_RIGHTS message contains this many complete RawFds.
                let count = (*header)
                    .cmsg_len
                    .saturating_sub(libc::CMSG_LEN(0) as usize)
                    / std::mem::size_of::<RawFd>();
                let fds =
                    std::slice::from_raw_parts(libc::CMSG_DATA(header).cast::<RawFd>(), count);
                files.extend(fds.iter().map(|&fd| OwnedFd::from_raw_fd(fd)));
            }
            header = libc::CMSG_NXTHDR(&msg, header);
        }
        (count as usize, msg.msg_flags, files)
    };
    if count == 0 {
        return Ok(None);
    }
    if flags & (libc::MSG_TRUNC | libc::MSG_CTRUNC) != 0 {
        return Err(io::Error::other("Truncated ACP launch request"));
    }
    packet.truncate(count);
    Ok(Some((packet, files)))
}

struct Foreground {
    child: Child,
    lifetime: StdStream,
    stopping: bool,
}

fn launch_worker(request: Launch, files: [OwnedFd; FD_COUNT]) -> Option<Foreground> {
    let [stdin, stdout, stderr, lifetime] = files;
    let mut lifetime = StdStream::from(lifetime);
    let checkout = PathBuf::from(&request.cwd);
    let filesystem = match request
        .fs_isolation
        .as_ref()
        .map(|policy| crate::signal_scope::filesystem_ruleset(policy, &checkout))
        .transpose()
    {
        Ok(ruleset) => ruleset,
        Err(error) => {
            let _ = send_launch_error(
                &mut lifetime,
                &format!("Could not apply the worker filesystem policy: {error}"),
            );
            return None;
        }
    };
    let mut command = std::process::Command::new(request.program);
    if request.fs_isolation.is_some() {
        crate::worker_process::apply_scoped_env_allowlist(&mut command);
    } else {
        crate::worker_process::strip_ambient_credentials(&mut command);
    }
    command
        .args(request.args)
        .current_dir(request.cwd)
        .envs(request.env)
        .stdin(Stdio::from(stdin))
        .stdout(Stdio::from(stdout))
        .stderr(Stdio::from(stderr));
    if let Some(git) = request
        .fs_isolation
        .as_ref()
        .and_then(|policy| policy.worker_git.as_ref())
    {
        command.envs(git.environment());
        if let Err(error) = crate::scoped_git::configure(&mut command, git) {
            let _ = send_launch_error(
                &mut lifetime,
                &format!("Could not install the scoped Git wrapper: {error}"),
            );
            return None;
        }
    }
    if let Some(policy) = &request.fs_isolation {
        if let Some(home) = &policy.harness_home {
            command
                .env("HOME", home)
                .env("XDG_CONFIG_HOME", home.join(".config"))
                .env("XDG_CACHE_HOME", home.join(".cache"))
                .env("XDG_DATA_HOME", home.join(".local/share"))
                .env("XDG_STATE_HOME", home.join(".local/state"));
        }
        for name in [
            "GH_TOKEN",
            "GITHUB_TOKEN",
            "GH_ENTERPRISE_TOKEN",
            "GITHUB_ENTERPRISE_TOKEN",
            "GIT_CONFIG_PARAMETERS",
            "GH_CONFIG_DIR",
        ] {
            command.env_remove(name);
        }
        command
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_COUNT", "0");
        if let Some(github) = &policy.github {
            command
                .env("GH_CONFIG_DIR", &github.config)
                .env("GH_PROMPT_DISABLED", "1")
                .env("GIT_TERMINAL_PROMPT", "0")
                .env("GIT_CONFIG_COUNT", "2")
                .env("GIT_CONFIG_KEY_0", "credential.https://github.com.helper")
                .env("GIT_CONFIG_VALUE_0", "")
                .env("GIT_CONFIG_KEY_1", "credential.https://github.com.helper")
                .env("GIT_CONFIG_VALUE_1", "!/usr/bin/gh auth git-credential");
        }
        if let Some(cache) = &policy.tool_cache {
            command
                .env("CARGO_HOME", cache.join("cargo"))
                .env("npm_config_cache", cache.join("npm"))
                .env("NPM_CONFIG_CACHE", cache.join("npm"))
                .env("npm_config_userconfig", cache.join("npmrc"))
                .env("NPM_CONFIG_USERCONFIG", cache.join("npmrc"))
                .env("PNPM_CONFIG_HOME", cache.join("pnpm-config"))
                .env("PIP_CONFIG_FILE", cache.join("pip.conf"))
                .env("NETRC", cache.join("netrc"))
                .env("GOCACHE", cache.join("go-build"))
                .env("YARN_ENABLE_GLOBAL_CACHE", "false")
                .env("GRADLE_USER_HOME", cache.join("gradle"))
                .env("MAVEN_USER_HOME", cache.join("maven"))
                .env("DOTNET_CLI_HOME", cache.join("dotnet"))
                .env("BUNDLE_USER_HOME", cache.join("bundle"));
            if policy.shared_tool_cache.is_some() {
                command.env("CARGO_CACHE_AUTO_CLEAN_FREQUENCY", "never");
            }
            if let Some(shared) = policy
                .shared_tool_cache
                .as_ref()
                .filter(|shared| shared.unverified && checkout.join("pom.xml").is_file())
            {
                let repository = shared.root.join("maven-repository");
                let mut options = command
                    .get_envs()
                    .find(|(name, _)| *name == "JDK_JAVA_OPTIONS")
                    .and_then(|(_, value)| value)
                    .unwrap_or_default()
                    .to_owned();
                let path = repository.as_os_str().as_encoded_bytes();
                if let Some(quote) = b"\"'".iter().copied().find(|quote| !path.contains(quote)) {
                    let marker = if quote == b'"' { "\"" } else { "'" };
                    options.push(" -Dmaven.repo.local=");
                    options.push(marker);
                    options.push(&repository);
                    options.push(marker);
                    options.push(" -Daether.syncContext.named.factory=file-lock -Daether.syncContext.named.nameMapper=file-gav");
                    command.env("JDK_JAVA_OPTIONS", options);
                }
            }
            for item in mh_core::dependency_cache::DEPENDENCY_CACHES {
                let root = policy
                    .shared_tool_cache
                    .as_ref()
                    .filter(|shared| item.share_for_checkout(shared.unverified, &checkout))
                    .map_or(cache, |shared| &shared.root);
                for variable in item.environment {
                    command.env(variable, root.join(item.directory));
                }
            }
            if let Some(shared) = policy
                .shared_tool_cache
                .as_ref()
                .filter(|shared| shared.compiled)
            {
                command
                    .env("GOCACHE", shared.root.join("go-build"))
                    .env("CCACHE_DIR", shared.root.join("ccache"))
                    .env("CCACHE_MAXSIZE", "5G");
                // sccache runs the compiler inside its daemon's filesystem policy.
                // Keep each daemon inside the checkout and private Cargo home it serves.
                let compiler = cache.join("sccache");
                command
                    .env("RUSTC_WRAPPER", "sccache")
                    .env("SCCACHE_DIR", &compiler)
                    .env("SCCACHE_SERVER_UDS", compiler.join("server.sock"))
                    .env("SCCACHE_CACHE_SIZE", "5G")
                    .env("SCCACHE_IGNORE_SERVER_IO_ERROR", "1")
                    .env("CARGO_INCREMENTAL", "0");
            }
        }
        if policy.tool_cache.is_none()
            && let Some(shared) = &policy.shared_tool_cache
        {
            for item in mh_core::dependency_cache::DEPENDENCY_CACHES {
                if item.share_for_checkout(shared.unverified, &checkout) {
                    for variable in item.environment {
                        command.env(variable, shared.root.join(item.directory));
                    }
                }
            }
        }
    }
    command.process_group(0);
    let parent = std::process::id() as libc::pid_t;
    // SAFETY: the pre-exec hook uses only system calls and inherits the launcher's Landlock scope.
    unsafe {
        command.pre_exec(move || {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM, 0, 0, 0) < 0 {
                return Err(io::Error::last_os_error());
            }
            if libc::getppid() != parent {
                return Err(io::Error::from_raw_os_error(libc::ESRCH));
            }
            if let Some(filesystem) = &filesystem {
                crate::signal_scope::enter(filesystem.as_raw_fd())?;
            }
            Ok(())
        });
    }
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            let _ = send_launch_error(
                &mut lifetime,
                &format!("Could not start the scoped worker: {error}"),
            );
            return None;
        }
    };
    let acknowledged = lifetime.write_all(&[1]).is_ok();
    if !acknowledged {
        stop_foreground(&mut child);
    }
    Some(Foreground {
        child,
        lifetime,
        stopping: !acknowledged,
    })
}

fn send_launch_error(output: &mut impl Write, details: &str) -> io::Result<()> {
    output.write_all(&[0])?;
    let bytes = details.as_bytes();
    output.write_all(&bytes[..bytes.len().min(MAX_LAUNCH_ERROR)])
}

fn stop_foreground(child: &mut Child) {
    if child.try_wait().is_ok_and(|status| status.is_none()) {
        // SAFETY: this unreaped child created its own process group before exec. Detached
        // groups remain in the member's scope and are collected when the whole scope closes.
        unsafe {
            libc::kill(-(child.id() as libc::pid_t), libc::SIGKILL);
        }
        let _ = child.kill();
    }
}

fn configure_subreaper() -> io::Result<()> {
    // SAFETY: Both flags affect only the current process and take no pointers.
    // The supervisor and launcher adopt detached descendants and protect their descriptors.
    if unsafe { libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0) } < 0
        || unsafe { libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0) } < 0
    {
        let error = io::Error::last_os_error();
        return Err(io::Error::other(format!(
            "Could not configure the worker subreaper: {error}"
        )));
    }
    Ok(())
}

fn report_startup(error: Option<&io::Error>) -> io::Result<()> {
    let mut output = io::stdout().lock();
    if let Some(error) = error {
        send_launch_error(&mut output, &error.to_string())?;
    } else {
        output.write_all(&[1])?;
    }
    output.flush()
}

fn launcher() -> io::Result<()> {
    // Enter once, so every incarnation inherits this exact signal domain.
    let startup = configure_subreaper().and_then(|()| {
        crate::signal_scope::guard_current_process().map_err(|error| {
            io::Error::other(format!("Could not enter the worker signal scope: {error}"))
        })
    });
    let report = report_startup(startup.as_ref().err());
    startup.and(report)?;
    let mut workers: Vec<Foreground> = Vec::new();
    let mut cache_leases: Vec<(PathBuf, OwnedFd)> = Vec::new();
    let launch_result = launch_loop(&mut workers, &mut cache_leases);
    // Keep the leases until the launcher's children are gone, even on error.
    let cleanup_result = kill_descendants(&children_path());
    launch_result.and(cleanup_result)
}

fn launch_loop(
    workers: &mut Vec<Foreground>,
    cache_leases: &mut Vec<(PathBuf, OwnedFd)>,
) -> io::Result<()> {
    let mut has_detached_workers = false;
    loop {
        let mut events = vec![libc::pollfd {
            fd: libc::STDIN_FILENO,
            events: libc::POLLIN,
            revents: 0,
        }];
        events.extend(workers.iter().map(|worker| libc::pollfd {
            fd: if worker.stopping {
                -1
            } else {
                worker.lifetime.as_raw_fd()
            },
            events: libc::POLLRDHUP,
            revents: 0,
        }));
        // SAFETY: poll may mutate this live array. Dormant scopes wait without polling.
        if unsafe {
            libc::poll(
                events.as_mut_ptr(),
                events.len() as libc::nfds_t,
                if !workers.is_empty() {
                    50
                } else if has_detached_workers {
                    1000
                } else {
                    -1
                },
            )
        } < 0
        {
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(error);
        }
        for (worker, event) in workers.iter_mut().zip(&events[1..]) {
            if !worker.stopping
                && event.revents & (libc::POLLRDHUP | libc::POLLHUP | libc::POLLERR) != 0
            {
                worker.stopping = true;
                stop_foreground(&mut worker.child);
            }
        }
        workers.retain_mut(|worker| match worker.child.try_wait() {
            Ok(None) => true,
            Ok(Some(status)) => {
                let code = status
                    .code()
                    .or_else(|| status.signal().map(|signal| 128 + signal))
                    .unwrap_or(-1);
                let _ = worker.lifetime.write_all(&code.to_ne_bytes());
                false
            }
            Err(_) => false,
        });
        if workers.is_empty() {
            has_detached_workers = reap_detached_workers()?;
            if !has_detached_workers {
                cache_leases.clear();
            }
        }
        if events[0].revents & (libc::POLLHUP | libc::POLLERR) != 0 {
            break;
        }
        if events[0].revents & libc::POLLIN != 0 {
            let Some((packet, mut files)) = receive_packet(libc::STDIN_FILENO)? else {
                break;
            };
            let request: Launch = serde_json::from_slice(&packet)?;
            if files.len() == FD_COUNT + 1 {
                let lease = files.pop().unwrap();
                let policy = request
                    .fs_isolation
                    .as_ref()
                    .filter(|policy| policy.shared_tool_cache.is_some())
                    .ok_or_else(|| io::Error::other("Unexpected shared cache lease"))?;
                if !cache_leases
                    .iter()
                    .any(|(data, _)| data == &policy.data_dir)
                {
                    cache_leases.push((policy.data_dir.clone(), lease));
                }
            }
            let files = files
                .try_into()
                .map_err(|_| io::Error::other("Invalid ACP launch descriptors"))?;
            if let Some(worker) = launch_worker(request, files) {
                workers.push(worker);
            }
        }
    }
    Ok(())
}

fn children_path() -> PathBuf {
    PathBuf::from(format!("/proc/self/task/{}/children", std::process::id()))
}

fn reap_detached_workers() -> io::Result<bool> {
    loop {
        // SAFETY: Only the launcher waits on adopted children, and there are
        // no foreground children whose exit status is still needed.
        let pid = unsafe { libc::waitpid(-1, std::ptr::null_mut(), libc::WNOHANG) };
        if pid == 0 {
            return Ok(true);
        }
        if pid < 0 {
            match io::Error::last_os_error() {
                error if error.raw_os_error() == Some(libc::ECHILD) => return Ok(false),
                error if error.kind() == io::ErrorKind::Interrupted => continue,
                error => return Err(error),
            }
        }
    }
}

fn reap(launcher: libc::pid_t, children: PathBuf) -> io::Result<()> {
    loop {
        // SAFETY: only this supervisor thread waits on its children; status is unused.
        let pid = unsafe { libc::waitpid(-1, std::ptr::null_mut(), 0) };
        if pid == launcher {
            break;
        }
        if pid < 0 && io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
            return Err(io::Error::last_os_error());
        }
    }
    kill_descendants(&children)
}

fn kill_descendants(children: &Path) -> io::Result<()> {
    loop {
        for child in fs::read_to_string(children)?
            .split_whitespace()
            .filter_map(|pid| pid.parse::<libc::pid_t>().ok())
        {
            // SAFETY: these are this subreaper's current direct children. No other thread
            // can reap them and release their PIDs between the proc read and this syscall.
            unsafe {
                libc::kill(child, libc::SIGKILL);
            }
        }
        loop {
            // SAFETY: only this supervisor waits; status is unused.
            let pid = unsafe { libc::waitpid(-1, std::ptr::null_mut(), libc::WNOHANG) };
            if pid > 0 {
                continue;
            }
            if pid < 0 {
                let error = io::Error::last_os_error();
                match error.raw_os_error() {
                    Some(libc::ECHILD) => return Ok(()),
                    Some(libc::EINTR) => continue,
                    _ => return Err(error),
                }
            }
            break;
        }
        // As each ancestor exits, its remaining descendants become our direct children.
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn fork_launcher(children: &Path) -> io::Result<libc::pid_t> {
    fs::read_to_string(children).map_err(|error| {
        io::Error::other(format!("Could not inspect worker scope children: {error}"))
    })?;
    configure_subreaper()?;
    // SAFETY: this helper is single threaded and has no asynchronous runtime.
    let child = unsafe { libc::fork() };
    if child < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(child)
}

/// Run before creating the main binary's Tokio runtime. Stdout reports readiness.
/// The inherited stdin control socket must never reach an ACP worker.
pub fn supervise() -> io::Result<()> {
    let children = children_path();
    let child = match fork_launcher(&children) {
        Ok(child) => child,
        Err(error) => {
            let _ = report_startup(Some(&error));
            return Err(error);
        }
    };
    if child == 0 {
        let result = launcher();
        // Only the launcher retains this inherited socket. It must close on worker exec.
        std::process::exit(i32::from(result.is_err()));
    }
    // SAFETY: The supervisor has no further use for its copies of the launch
    // socket or the startup pipe. Only the launcher owns the protocol now.
    unsafe {
        libc::close(libc::STDIN_FILENO);
        libc::close(libc::STDOUT_FILENO);
    }
    reap(child, children)
}
