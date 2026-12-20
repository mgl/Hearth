//! A relay that has shut down hands its port back: one started right after
//! on the same address can bind it.

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_restart_binds_the_same_port_at_once() {
    let mut config = hearth_server::Config {
        listen: "127.0.0.1:0".parse().unwrap(),
        ..Default::default()
    };
    let mut server = hearth_server::start(config.clone()).await.unwrap();
    config.listen = server.addr;
    for i in 0..50 {
        server.shutdown().await;
        server = hearth_server::start(config.clone())
            .await
            .unwrap_or_else(|e| panic!("restart {i}: {e:#}"));
    }
    server.shutdown().await;
}
