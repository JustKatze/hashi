//! Runs the clients against real servers: the system's `sshd` and Python's `pyftpdlib`.
//!
//! A test whose server isn't installed passes without doing anything, unless
//! `HASHI_REQUIRE_SERVERS` is set (as in CI).
#![cfg(unix)]

use std::io::{BufRead, BufReader};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use hashi_core::{
    AuthMethod, AutoSyncConfig, AutoSyncEvent, AutoSyncHandle, ConnectionProfile, FileEntry,
    HashiError, KnownHostsStore, ProgressCallback, Protocol, RemoteClient, TransferManager,
    TransferStatus, connect, ensure_remote_dir, plan_download, plan_upload, remove_remote,
};
use tempfile::TempDir;
use tokio::sync::{Mutex, mpsc};

type Hosts = Arc<Mutex<KnownHostsStore>>;

struct Server {
    child: Child,
    dir: TempDir,
    port: u16,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Server {
    /// The directory the tests work in, as a local path.
    fn root(&self) -> PathBuf {
        self.dir.path().join("root")
    }

    fn known_hosts(&self) -> Hosts {
        let path = self.dir.path().join("known_hosts.json");
        Arc::new(Mutex::new(KnownHostsStore::with_path(path)))
    }
}

fn missing(what: &str) -> Option<Server> {
    assert!(
        std::env::var_os("HASHI_REQUIRE_SERVERS").is_none(),
        "{what} is not available"
    );
    eprintln!("skipped: {what} is not available");
    None
}

fn keygen(path: &Path, passphrase: &str) {
    let status = Command::new("ssh-keygen")
        .args(["-q", "-t", "ed25519", "-N", passphrase, "-f"])
        .arg(path)
        .status()
        .unwrap();
    assert!(status.success());
}

fn start_sshd() -> Option<Server> {
    let Some(sshd) = ["/usr/sbin/sshd", "/usr/bin/sshd"]
        .into_iter()
        .find(|p| Path::new(p).exists())
    else {
        return missing("sshd");
    };
    let dir = TempDir::new().unwrap();
    std::fs::create_dir(dir.path().join("root")).unwrap();
    keygen(&dir.path().join("host_key"), "");
    keygen(&dir.path().join("id"), "");
    keygen(&dir.path().join("id_locked"), "open sesame");
    let authorized: String = ["id.pub", "id_locked.pub"]
        .map(|f| std::fs::read_to_string(dir.path().join(f)).unwrap())
        .concat();
    std::fs::write(dir.path().join("authorized_keys"), authorized).unwrap();

    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let base = dir.path().display();
    let config = format!(
        "ListenAddress 127.0.0.1\nPort {port}\nHostKey {base}/host_key\nPidFile none\n\
         AuthorizedKeysFile {base}/authorized_keys\nStrictModes no\nUsePAM no\n\
         PasswordAuthentication no\nSubsystem sftp internal-sftp\n"
    );
    std::fs::write(dir.path().join("sshd_config"), config).unwrap();

    let child = Command::new(sshd)
        .args(["-D", "-e", "-f"])
        .arg(dir.path().join("sshd_config"))
        .stderr(std::fs::File::create(dir.path().join("log")).unwrap())
        .spawn()
        .unwrap();
    let server = Server { child, dir, port };
    let started = Instant::now();
    while TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "sshd did not start: {}",
            std::fs::read_to_string(server.dir.path().join("log")).unwrap()
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    Some(server)
}

fn start_ftpd(max_connections: usize) -> Option<Server> {
    let available = Command::new("python3")
        .args(["-c", "import pyftpdlib"])
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    if !available {
        return missing("pyftpdlib");
    }
    let dir = TempDir::new().unwrap();
    std::fs::create_dir(dir.path().join("root")).unwrap();
    let mut child = Command::new("python3")
        .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/ftp_server.py"))
        .arg(dir.path().join("root"))
        .arg(max_connections.to_string())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let port = line.trim().parse().expect("the FTP server prints its port");
    Some(Server { child, dir, port })
}

fn sftp_profile(server: &Server, key: &str, passphrase: Option<&str>) -> ConnectionProfile {
    let mut profile = ConnectionProfile::new("test", Protocol::Sftp, "127.0.0.1");
    profile.port = server.port;
    let user = Command::new("id").arg("-un").output().unwrap().stdout;
    profile.username = String::from_utf8(user).unwrap().trim().to_string();
    profile.auth = AuthMethod::KeyFile {
        path: server.dir.path().join(key).display().to_string(),
        passphrase: passphrase.map(Into::into),
    };
    profile
}

async fn trust_and_connect(server: &Server) -> Arc<dyn RemoteClient> {
    let hosts = server.known_hosts();
    let profile = sftp_profile(server, "id", None);
    let Err(HashiError::UntrustedHostKey {
        host,
        port,
        fingerprint,
        ..
    }) = connect(&profile, hosts.clone()).await
    else {
        panic!("an unknown host key must be reported");
    };
    hosts.lock().await.trust(&host, port, fingerprint).unwrap();
    connect(&profile, hosts).await.unwrap()
}

async fn ftp_connect(server: &Server) -> Arc<dyn RemoteClient> {
    let mut profile = ConnectionProfile::new("test", Protocol::Ftp, "127.0.0.1");
    profile.port = server.port;
    profile.username = "deploy".into();
    profile.auth = AuthMethod::Password("secret".into());
    connect(&profile, server.known_hosts()).await.unwrap()
}

fn no_progress() -> ProgressCallback {
    Arc::new(|_, _| {})
}

fn flag() -> Arc<AtomicBool> {
    Arc::default()
}

fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

async fn find(client: &dyn RemoteClient, dir: &str, name: &str) -> FileEntry {
    let entries = client.list_dir(dir).await.unwrap();
    entries.into_iter().find(|e| e.name == name).unwrap()
}

/// What both protocols must do the same way. `remote` is the remote path of `server.root()`.
async fn check_client(server: &Server, client: Arc<dyn RemoteClient>, remote: &str) {
    let root = server.root();
    let local = TempDir::new().unwrap();
    let c = client.as_ref();
    let at = |name: &str| format!("{}/{name}", remote.trim_end_matches('/'));

    // Upload, replace, download: contents and permissions survive, no temporary file remains.
    let source = local.path().join("page.html");
    std::fs::write(&source, vec![b'a'; 300_000]).unwrap();
    c.upload_file(&source, &at("page.html"), no_progress(), flag())
        .await
        .unwrap();
    std::fs::set_permissions(root.join("page.html"), PermissionsExt::from_mode(0o640)).unwrap();
    std::fs::write(&source, "new").unwrap();
    c.upload_file(&source, &at("page.html"), no_progress(), flag())
        .await
        .unwrap();
    assert_eq!(std::fs::read(root.join("page.html")).unwrap(), b"new");
    let mode = std::fs::metadata(root.join("page.html")).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o640);
    assert_eq!(names(&root), ["page.html"]);

    let target = local.path().join("copy.html");
    c.download_file(&at("page.html"), &target, no_progress(), flag())
        .await
        .unwrap();
    assert_eq!(std::fs::read(&target).unwrap(), b"new");

    // An aborted transfer leaves the old file as it was.
    std::fs::write(&source, vec![b'b'; 5_000_000]).unwrap();
    std::fs::write(root.join("big"), vec![b'c'; 5_000_000]).unwrap();
    for upload in [true, false] {
        let cancel = flag();
        let stop = cancel.clone();
        let progress: ProgressCallback = Arc::new(move |done, _| {
            if done > 100_000 {
                stop.store(true, Ordering::Relaxed);
            }
        });
        let result = if upload {
            c.upload_file(&source, &at("page.html"), progress, cancel).await
        } else {
            c.download_file(&at("big"), &target, progress, cancel).await
        };
        assert!(matches!(result, Err(HashiError::Cancelled)), "{result:?}");
    }
    assert_eq!(std::fs::read(root.join("page.html")).unwrap(), b"new");
    assert_eq!(std::fs::read(&target).unwrap(), b"new");
    assert_eq!(names(&root), ["big", "page.html"]);
    assert_eq!(names(local.path()), ["copy.html", "page.html"]);

    // A missing file or folder is an error, and the connection still works afterwards.
    let missing = local.path().join("missing");
    assert!(c.download_file(&at("nope"), &missing, no_progress(), flag()).await.is_err());
    assert!(!missing.exists());
    assert!(c.list_dir(&at("nope")).await.is_err());
    assert!(c.stat(&at("nope")).await.unwrap().is_none());
    c.ping_ms().await.unwrap();

    // Links to folders can be opened; deleting never follows them.
    std::fs::create_dir_all(root.join("real/sub")).unwrap();
    std::fs::write(root.join("real/keep"), "x").unwrap();
    symlink(root.join("real"), root.join("link")).unwrap();
    let link = find(c, remote, "link").await;
    assert!(link.is_dir && link.is_symlink);
    assert_eq!(c.list_dir(&link.path).await.unwrap().len(), 2);

    // Folders in both directions, with the files that exist reported.
    let site = local.path().join("site");
    std::fs::create_dir_all(site.join("css/deep")).unwrap();
    std::fs::create_dir_all(site.join("empty")).unwrap();
    std::fs::write(site.join("index.html"), "1").unwrap();
    std::fs::write(site.join("css/deep/a b.css"), "2").unwrap();
    std::fs::create_dir(root.join("site")).unwrap();
    std::fs::write(root.join("site/index.html"), "old").unwrap();

    let transfers = TransferManager::new(4);
    let plan = plan_upload(c, &site, remote).await.unwrap();
    assert_eq!(plan.conflicts(), ["index.html"]);
    for id in plan.clone().execute(&client, &transfers, false).await.unwrap() {
        assert_eq!(transfers.completion(id).await.unwrap(), TransferStatus::Completed);
    }
    assert_eq!(std::fs::read(root.join("site/index.html")).unwrap(), b"old");
    assert_eq!(std::fs::read(root.join("site/css/deep/a b.css")).unwrap(), b"2");
    assert!(root.join("site/empty").is_dir());
    for id in plan.execute(&client, &transfers, true).await.unwrap() {
        assert_eq!(transfers.completion(id).await.unwrap(), TransferStatus::Completed);
    }
    assert_eq!(std::fs::read(root.join("site/index.html")).unwrap(), b"1");

    let back = TempDir::new().unwrap();
    let entry = find(c, remote, "site").await;
    let plan = plan_download(c, &entry, back.path()).await.unwrap();
    assert!(plan.conflicts().is_empty());
    for id in plan.execute(&client, &transfers, false).await.unwrap() {
        assert_eq!(transfers.completion(id).await.unwrap(), TransferStatus::Completed);
    }
    assert_eq!(std::fs::read(back.path().join("site/css/deep/a b.css")).unwrap(), b"2");
    assert!(back.path().join("site/empty").is_dir());

    symlink(root.join("real"), root.join("site/link")).unwrap();
    remove_remote(c, &at("site"), true).await.unwrap();
    assert!(!root.join("site").exists());
    assert_eq!(names(&root.join("real")), ["keep", "sub"]);

    ensure_remote_dir(c, &at("x/y/z")).await.unwrap();
    assert!(root.join("x/y/z").is_dir());

    // AutoSync: a new file, and a whole folder that is moved in.
    let watched = TempDir::new().unwrap();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let handle = AutoSyncHandle::start(
        AutoSyncConfig::new(watched.path().to_path_buf(), at("sync")),
        client.clone(),
        Arc::new(transfers),
        tx,
    )
    .unwrap();
    std::fs::write(watched.path().join("one.txt"), "1").unwrap();
    std::fs::rename(&site, watched.path().join("moved")).unwrap();
    let mut synced = Vec::new();
    while synced.len() < 3 {
        match tokio::time::timeout(Duration::from_secs(10), rx.recv()).await {
            Ok(Some(AutoSyncEvent::SyncedFile { relative_path, .. })) => synced.push(relative_path),
            Ok(Some(AutoSyncEvent::Started { .. })) => {}
            other => panic!("after {synced:?}: {other:?}"),
        }
    }
    drop(handle);
    synced.sort();
    assert_eq!(synced, ["moved/css/deep/a b.css", "moved/index.html", "one.txt"]);
    assert_eq!(std::fs::read(root.join("sync/moved/index.html")).unwrap(), b"1");
}

#[tokio::test(flavor = "multi_thread")]
async fn sftp_client() {
    let Some(server) = start_sshd() else { return };
    let client = trust_and_connect(&server).await;
    let remote = server.root().display().to_string();
    check_client(&server, client.clone(), &remote).await;

    // Uploading to a link writes to the file it points to.
    let root = server.root();
    let source = server.dir.path().join("source");
    std::fs::write(&source, "through the link").unwrap();
    std::fs::write(root.join("target"), "old").unwrap();
    symlink(root.join("target"), root.join("alias")).unwrap();
    client
        .upload_file(&source, &format!("{remote}/alias"), no_progress(), flag())
        .await
        .unwrap();
    assert!(root.join("alias").is_symlink());
    assert_eq!(std::fs::read(root.join("target")).unwrap(), b"through the link");

    // A folder that takes no new files still allows changing an existing one.
    std::fs::create_dir(root.join("locked")).unwrap();
    std::fs::write(root.join("locked/file"), "old").unwrap();
    std::fs::set_permissions(root.join("locked"), PermissionsExt::from_mode(0o555)).unwrap();
    client
        .upload_file(&source, &format!("{remote}/locked/file"), no_progress(), flag())
        .await
        .unwrap();
    std::fs::set_permissions(root.join("locked"), PermissionsExt::from_mode(0o755)).unwrap();
    assert_eq!(std::fs::read(root.join("locked/file")).unwrap(), b"through the link");
}

#[tokio::test(flavor = "multi_thread")]
async fn changed_host_key_is_reported_and_refused() {
    let Some(server) = start_sshd() else { return };
    let hosts = server.known_hosts();
    let old = "SHA256:previously-trusted".to_string();
    hosts
        .lock()
        .await
        .trust("127.0.0.1", server.port, old.clone())
        .unwrap();
    for _ in 0..2 {
        match connect(&sftp_profile(&server, "id", None), hosts.clone()).await {
            Err(HashiError::UntrustedHostKey {
                previously_known, ..
            }) => assert_eq!(previously_known.as_ref(), Some(&old)),
            Err(err) => panic!("{err}"),
            Ok(_) => panic!("connected to a server with a different key"),
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn encrypted_key_asks_for_its_passphrase() {
    let Some(server) = start_sshd() else { return };
    drop(trust_and_connect(&server).await);
    let hosts = server.known_hosts();
    for (passphrase, expected_wrong) in [(None, false), (Some("nope"), true)] {
        match connect(&sftp_profile(&server, "id_locked", passphrase), hosts.clone()).await {
            Err(HashiError::PassphraseRequired { wrong, .. }) => assert_eq!(wrong, expected_wrong),
            Err(err) => panic!("{err}"),
            Ok(_) => panic!("connected without the passphrase"),
        }
    }
    let unlocked = sftp_profile(&server, "id_locked", Some("open sesame"));
    connect(&unlocked, hosts).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn lost_connection_is_noticed() {
    let Some(server) = start_ftpd(10) else { return };
    let client = ftp_connect(&server).await;
    client.ping_ms().await.unwrap();
    drop(server);
    assert!(client.ping_ms().await.is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn ftp_client() {
    let Some(server) = start_ftpd(10) else { return };
    let client = ftp_connect(&server).await;
    assert_eq!(client.initial_dir().await.unwrap(), "/");
    check_client(&server, client.clone(), "/").await;

    let evil = client.mkdir("/a\r\nDELE /page.html").await;
    assert!(matches!(evil, Err(HashiError::Protocol(_))));
}

#[tokio::test(flavor = "multi_thread")]
async fn ftp_browsing_works_during_a_transfer() {
    let Some(server) = start_ftpd(10) else { return };
    std::fs::write(server.root().join("big"), vec![0u8; 2_000_000]).unwrap();
    let client = ftp_connect(&server).await;

    // The transfer blocks in its progress callback until the listing has succeeded.
    let listed = flag();
    let wait = listed.clone();
    let progress: ProgressCallback = Arc::new(move |done, _| {
        let started = Instant::now();
        while done > 0 && !wait.load(Ordering::Relaxed) {
            assert!(started.elapsed() < Duration::from_secs(10), "listing was blocked");
            // Hands this worker's other duties, such as waiting for sockets, to another thread.
            tokio::task::block_in_place(|| std::thread::sleep(Duration::from_millis(5)));
        }
    });
    let target = server.dir.path().join("copy");
    let (download, listing) = tokio::join!(
        tokio::spawn({
            let client = client.clone();
            async move { client.download_file("/big", &target, progress, flag()).await }
        }),
        async {
            tokio::time::sleep(Duration::from_millis(200)).await;
            let entries = client.list_dir("/").await;
            listed.store(true, Ordering::Relaxed);
            entries
        }
    );
    assert_eq!(listing.unwrap().len(), 1);
    assert_eq!(download.unwrap().unwrap(), 2_000_000);
}

#[tokio::test(flavor = "multi_thread")]
async fn ftp_transfers_share_the_connections_a_server_allows() {
    // One for browsing and two for transfers, with four transfers at a time.
    let Some(server) = start_ftpd(3) else { return };
    let client = ftp_connect(&server).await;
    let source = server.dir.path().join("source");
    std::fs::write(&source, vec![1u8; 200_000]).unwrap();
    let transfers = TransferManager::new(4);
    let ids: Vec<_> = (0..12)
        .map(|i| transfers.enqueue_upload(client.clone(), source.clone(), format!("/file{i}")))
        .collect();
    for id in ids {
        assert_eq!(transfers.completion(id).await.unwrap(), TransferStatus::Completed);
    }
    assert_eq!(names(&server.root()).len(), 12);
}
