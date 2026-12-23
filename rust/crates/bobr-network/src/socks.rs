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

//! A local port which leads to one address through a SOCKS proxy, for a driver which has no
//! way to be given a proxy password other than the command line of its process.

use std::net::SocketAddr;

use tokio::net::{TcpListener, TcpStream};
use tokio::runtime::Runtime;
use tokio_socks::tcp::{Socks4Stream, Socks5Stream};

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

/// SOCKS5, and SOCKS4 when the proxy answers only that, as `java.net.SocksSocketImpl` does.
async fn connect(proxy: &Proxy, host: &str, port: u16) -> Result<TcpStream, Failure> {
    let server = (proxy.host.as_str(), proxy.port);
    let target = (host, port);
    let five = match &proxy.user {
        Some((user, password)) => {
            Socks5Stream::connect_with_password(server, target, user, password.expose()).await
        }
        None => Socks5Stream::connect(server, target).await,
    };
    match five {
        Ok(stream) => Ok(stream.into_inner()),
        // the version 4 reply starts with 0 where version 5 has 5
        Err(tokio_socks::Error::InvalidResponseVersion) => {
            let four = match &proxy.user {
                Some((user, _)) => Socks4Stream::connect_with_userid(server, target, user).await,
                None => Socks4Stream::connect(server, target).await,
            };
            four.map(Socks4Stream::into_inner)
                .map_err(|_| Failure::Proxy)
        }
        Err(_) => Err(Failure::Proxy),
    }
}

impl Drop for Forward {
    fn drop(&mut self) {
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_background();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::thread;

    use super::*;

    #[test]
    fn a_proxy_which_knows_only_version_4_is_used() {
        let server = TcpListener::bind("127.0.0.1:0").expect("port");
        let port = server.local_addr().expect("address").port();
        thread::spawn(move || {
            for mut socket in server.incoming().map_while(Result::ok) {
                let mut first = [0; 64];
                if socket.read(&mut first).unwrap_or(0) == 0 {
                    continue;
                }
                // version 4 answers 0, then "granted" or "refused"
                let granted = if first[0] == 4 { 90 } else { 91 };
                _ = socket.write_all(&[0, granted, 0, 0, 0, 0, 0, 0]);
                if granted == 90 {
                    _ = socket.write_all(b"through");
                }
            }
        });
        let proxy = Proxy {
            host: "127.0.0.1".into(),
            port,
            user: None,
        };
        let forward = Forward::open(proxy, "127.0.0.1".into(), 1).expect("open");
        let mut text = [0; 7];
        std::net::TcpStream::connect(forward.local_address())
            .expect("connect")
            .read_exact(&mut text)
            .expect("read");
        assert_eq!(&text, b"through");
    }
}
