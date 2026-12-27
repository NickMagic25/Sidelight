use super::*;
use axum::body::Body;
use std::time::Duration;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream, UnixListener},
    time::timeout,
};

#[test]
fn only_the_desktop_upgrade_is_accepted() {
    let request = || {
        Request::builder()
            .method("POST")
            .header(header::AUTHORIZATION, "Bearer fixture")
            .header(header::CONNECTION, "Upgrade")
            .header(header::UPGRADE, PROTOCOL)
    };
    let valid = request().body(Body::empty()).unwrap();
    assert!(reject(&valid).is_none());
    for invalid in [
        request().header(header::ORIGIN, "https://store.example"),
        request().header(header::AUTHORIZATION, "Bearer duplicate"),
        Request::builder().header(header::AUTHORIZATION, "Basic fixture"),
    ] {
        assert_eq!(
            reject(&invalid.body(Body::empty()).unwrap())
                .unwrap()
                .status(),
            403
        );
    }
    for invalid in [
        request().version(Version::HTTP_2),
        request().header(header::CONTENT_LENGTH, "1"),
        request().header(header::TRANSFER_ENCODING, "chunked"),
        request().header(header::UPGRADE, "other"),
        request().uri("/?code=private"),
        Request::builder()
            .header(header::AUTHORIZATION, "Bearer fixture")
            .header(header::CONNECTION, "Upgrade"),
    ] {
        assert_eq!(
            reject(&invalid.body(Body::empty()).unwrap())
                .unwrap()
                .status(),
            400
        );
    }
}

#[tokio::test]
async fn actual_upgrade_preserves_early_bytes_caps_the_streams_and_closes_both_ends() {
    // Keep the generated path short for sockaddr_un on macOS.
    let tmp = tempfile::tempdir_in("/tmp").unwrap();
    let state = crate::test_state(tmp.path()).await;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let router = crate::routes(state.clone(), "fixture".to_owned());
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let connect = |expected: u16| async move {
        let mut client = BufReader::new(TcpStream::connect(addr).await.unwrap());
        let request = format!(
            "POST /api/v1/enrollment HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer fixture\r\nConnection: Upgrade\r\nUpgrade: {PROTOCOL}\r\nContent-Length: 0\r\n\r\nhello"
        );
        client
            .get_mut()
            .write_all(request.as_bytes())
            .await
            .unwrap();
        let mut headers = String::new();
        while !headers.ends_with("\r\n\r\n") {
            assert_ne!(client.read_line(&mut headers).await.unwrap(), 0);
        }
        assert!(
            headers.starts_with(&format!("HTTP/1.1 {expected} ")),
            "{headers}"
        );
        if expected == 101 {
            let lower = headers.to_ascii_lowercase();
            assert!(lower.contains("connection: upgrade\r\n"));
            assert!(lower.contains(&format!("upgrade: {PROTOCOL}\r\n")));
        }
        client
    };
    timeout(Duration::from_secs(5), async {
        drop(connect(409).await);
        let receiver = UnixListener::bind(state.state.join("enroll.sock")).unwrap();
        let mut streams = Vec::new();
        for _ in 0..3 {
            let mut client = connect(101).await;
            let (mut socket, _) = receiver.accept().await.unwrap();
            let mut bytes = [0; 5];
            socket.read_exact(&mut bytes).await.unwrap();
            assert_eq!(&bytes, b"hello");
            socket.write_all(b"reply").await.unwrap();
            client.read_exact(&mut bytes).await.unwrap();
            assert_eq!(&bytes, b"reply");
            streams.push((client, socket));
        }
        drop(connect(409).await);
        let (mut client, socket) = streams.pop().unwrap();
        drop(socket);
        assert_eq!(client.read(&mut [0]).await.unwrap(), 0);
        let (client, mut socket) = streams.pop().unwrap();
        drop(client);
        assert_eq!(socket.read(&mut [0]).await.unwrap(), 0);
        drop(streams);
        while state.control.relays.available_permits() != 3 {
            tokio::task::yield_now().await
        }
    })
    .await
    .unwrap();
    server.abort();
}
