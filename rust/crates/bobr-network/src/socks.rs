/*
 * DBeaver - Universal Database Manager
 * Copyright (C) 2010-2026 DBeaver Corp and others
 *
 * Licensed under the Apache License, Version 2.0 (the "License");
 * you may not use this file except in compliance with the License.
 * You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing, software
 * distributed under the License is distributed on an "AS IS" BASIS,
 * WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
 * See the License for the specific language governing permissions and
 * limitations under the License.
 */

//! A local port which leads to one address through a SOCKS5 proxy, for a driver which has no
//! way to be given a proxy password other than the command line of its process.

use std::net::SocketAddr;

use tokio::net::{TcpListener, TcpStream};
use tokio::runtime::Runtime;
use tokio_socks::tcp::Socks5Stream;

use crate::ssh::{Failure, Proxy};

/// The port is open while this lives.
pub struct Forward {
    local: SocketAddr,
    runtime: Option<Runtime>,
}

impl Forward {
    /// Fails at once if the proxy cannot reach the address. Call it from a job.
    pub fn open(proxy: Proxy, host: String, port: u16) -> Result<Self, Failure> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .map_err(|_| Failure::LocalPort)?;
        let listener = runtime.block_on(async {
            let probe = tokio::time::timeout(LIMIT, connect(&proxy, &host, port));
            probe.await.map_err(|_| Failure::Timeout)??;
            TcpListener::bind("127.0.0.1:0")
                .await
                .map_err(|_| Failure::LocalPort)
        })?;
        let local = listener.local_addr().map_err(|_| Failure::LocalPort)?;
        runtime.spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let (proxy, host) = (proxy.clone(), host.clone());
                tokio::spawn(async move {
                    if let Ok(mut remote) = connect(&proxy, &host, port).await {
                        _ = tokio::io::copy_bidirectional(&mut socket, &mut remote).await;
                    }
                });
            }
        });
        Ok(Self {
            local,
            runtime: Some(runtime),
        })
    }

    /// Where the driver connects.
    pub fn local_address(&self) -> SocketAddr {
        self.local
    }
}

const LIMIT: std::time::Duration = std::time::Duration::from_secs(20);

async fn connect(
    proxy: &Proxy,
    host: &str,
    port: u16,
) -> Result<Socks5Stream<TcpStream>, Failure> {
    let server = (proxy.host.as_str(), proxy.port);
    let target = (host, port);
    match &proxy.user {
        Some((user, password)) => {
            Socks5Stream::connect_with_password(server, target, user, password.expose()).await
        }
        None => Socks5Stream::connect(server, target).await,
    }
    .map_err(|_| Failure::Proxy)
}

impl Drop for Forward {
    fn drop(&mut self) {
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_background();
        }
    }
}
