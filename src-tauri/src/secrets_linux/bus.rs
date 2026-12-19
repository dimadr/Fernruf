//! Keep the library's encrypted DH session. Its CreateItem and Delete helpers
//! automatically issue Prompt on some replies, so deny that message before
//! transmission. Only explicit unlock gets a separate interactive connection.
use super::{SecretError, UNLOCK_TIMEOUT, valid_collection_path};
use futures_util::StreamExt;
use std::{
    io,
    os::fd::{BorrowedFd, OwnedFd},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::UnixStream,
};
use zbus::{
    Connection, Message, OwnedObjectPath, OwnedVariant, Proxy,
    connection::socket::{BoxedSplit, ReadHalf, Split, WriteHalf},
    export::async_trait::async_trait,
};

#[derive(Debug)]
struct Reader(tokio::net::unix::OwnedReadHalf);
#[derive(Debug)]
struct Writer(tokio::net::unix::OwnedWriteHalf);

#[async_trait]
impl ReadHalf for Reader {
    async fn recvmsg(&mut self, buf: &mut [u8]) -> io::Result<(usize, Vec<OwnedFd>)> {
        Ok((self.0.read(buf).await?, vec![]))
    }
}
#[async_trait]
impl WriteHalf for Writer {
    // The byte-oriented method is for the authentication handshake only.
    async fn sendmsg(&mut self, data: &[u8], fds: &[BorrowedFd<'_>]) -> io::Result<usize> {
        if !fds.is_empty() {
            return Err(io::ErrorKind::Unsupported.into());
        }
        self.0.write(data).await
    }
    fn can_resume_writes(&self) -> bool {
        false
    }
    async fn send_message(&mut self, msg: &Message) -> zbus::Result<()> {
        if msg
            .header()
            .member()
            .is_some_and(|m| m.as_str() == "Prompt")
        {
            return Err(zbus::Error::Failure("interaction required".into()));
        }
        self.0.write_all(msg.data().bytes()).await?;
        Ok(())
    }
    async fn close(&mut self) -> io::Result<()> {
        self.0.shutdown().await
    }
}

pub(super) async fn silent_connection() -> zbus::Result<Connection> {
    use zbus::address::{Transport, transport::UnixSocket};
    let address = zbus::Address::session()?;
    let Transport::Unix(unix) = address.transport() else {
        return Err(zbus::Error::Failure("local session bus required".into()));
    };
    let UnixSocket::File(path) = unix.path() else {
        return Err(zbus::Error::Failure("filesystem bus required".into()));
    };
    let (r, w) = UnixStream::connect(path).await?.into_split();
    let socket: BoxedSplit = Split::new(Box::new(Reader(r)), Box::new(Writer(w)));
    zbus::connection::Builder::socket(socket).build().await
}

fn dbus(_: zbus::Error) -> SecretError {
    SecretError::Indeterminate("Secret Service interaction failed".into())
}

pub(super) async fn unlock() -> Result<(), SecretError> {
    let conn = Connection::session().await.map_err(dbus)?;
    let bus = Proxy::new(
        &conn,
        "org.freedesktop.DBus",
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
    )
    .await
    .map_err(dbus)?;
    let owner: String = bus
        .call("GetNameOwner", &("org.freedesktop.secrets",))
        .await
        .map_err(dbus)?;
    let service = Proxy::new(
        &conn,
        owner.as_str(),
        "/org/freedesktop/secrets",
        "org.freedesktop.Secret.Service",
    )
    .await
    .map_err(dbus)?;
    let path: OwnedObjectPath = service
        .call("ReadAlias", &("default",))
        .await
        .map_err(dbus)?;
    valid_collection_path(path.as_str())?;
    let (done, prompt): (Vec<OwnedObjectPath>, OwnedObjectPath) = service
        .call("Unlock", &(vec![path.clone()],))
        .await
        .map_err(dbus)?;
    if prompt.as_str() == "/" {
        if !done.contains(&path) {
            return Err(SecretError::Locked);
        }
    } else {
        let proxy = Proxy::new(
            &conn,
            owner.as_str(),
            prompt.as_str(),
            "org.freedesktop.Secret.Prompt",
        )
        .await
        .map_err(dbus)?;
        run_prompt(&proxy, &path).await?;
    }
    let current: OwnedObjectPath = service
        .call("ReadAlias", &("default",))
        .await
        .map_err(dbus)?;
    let now: String = bus
        .call("GetNameOwner", &("org.freedesktop.secrets",))
        .await
        .map_err(dbus)?;
    if current != path || now != owner {
        return Err(SecretError::Locked);
    }
    Ok(())
}

async fn run_prompt(proxy: &Proxy<'_>, path: &OwnedObjectPath) -> Result<(), SecretError> {
    let mut replies = proxy.receive_signal("Completed").await.map_err(dbus)?;
    let result = tokio::time::timeout(UNLOCK_TIMEOUT, async {
        let _: () = proxy.call("Prompt", &("",)).await.map_err(dbus)?;
        let msg = replies.next().await.ok_or(SecretError::Locked)?;
        let (dismissed, items): (bool, OwnedVariant) = msg.body().deserialize().map_err(dbus)?;
        if dismissed || !Vec::<OwnedObjectPath>::try_from(items).is_ok_and(|v| v.contains(path)) {
            return Err(SecretError::Locked);
        }
        Ok(())
    })
    .await;
    if !matches!(result, Ok(Ok(()))) {
        let _ = tokio::time::timeout(
            std::time::Duration::from_millis(300),
            proxy.call_noreply("Dismiss", &()),
        )
        .await;
    }
    result.map_err(|_| SecretError::Timeout)?
}

#[cfg(test)]
#[test]
fn private_linux_bus_prompt() {
    if std::env::var("FERNRUF_TEST_BUS").as_deref() != Ok("private") {
        return;
    }
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let silent = silent_connection().await.unwrap();
        let proxy = Proxy::new(
            &silent,
            "org.freedesktop.secrets",
            "/org/freedesktop/secrets/prompt/1",
            "org.freedesktop.Secret.Prompt",
        )
        .await
        .unwrap();
        let denied: zbus::Result<()> = proxy.call("Prompt", &("",)).await;
        assert!(denied.is_err());
        unlock().await.unwrap();
        assert!(matches!(unlock().await, Err(SecretError::Locked)));
        assert!(matches!(unlock().await, Err(SecretError::Timeout)));
    });
}
