//! 启动就绪与 Hindsight 的关系（§3）。
//!
//! 记忆服务是一个网络那头的东西：它不回话时 Gateway 不能等它——就绪（绑监听、写发现文件）不碰 Hindsight，
//! 记忆命令报「连不上」，retain 泵失败了留在 pending 下一拍再试。

use std::time::Duration;

/// 一个收下连接就再也不回话的端点：客户端读到的是「没有响应」，不是「连不上」。
async fn a_silent_endpoint() -> u16 {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("占一个端口");
    let port = listener.local_addr().expect("端口").port();
    tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((stream, _)) = listener.accept().await {
            held.push(stream);
        }
    });
    port
}

fn config_pointing_at(port: u16) -> String {
    format!(
        "{}\n[memory.hindsight]\nurl = \"http://127.0.0.1:{port}\"\n",
        crate::harness::memory_config()
    )
}

/// 端点不回话时 Gateway 照样起得来、发现文件照样写、HTTP 照样收请求；记忆服务清单问不通只在 `error` 里说。
#[tokio::test]
async fn a_silent_hindsight_never_holds_up_readiness() {
    let port = a_silent_endpoint().await;
    let mut started = tokio::time::timeout(
        Duration::from_secs(10),
        super::gateway(&config_pointing_at(port)).start(),
    )
    .await
    .expect("就绪不该等 Hindsight");

    let discovery = started.home.join("runtime/gateway.json");
    assert!(discovery.is_file(), "{}", discovery.display());

    let (status, body) = started.get("/healthz").await;
    assert_eq!(status, 200, "{body}");

    let state = started.state();
    assert!(state.memories().service.backend().is_some(), "配了就接上");

    started.stop().await;
}
