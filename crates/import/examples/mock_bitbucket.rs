use std::net::SocketAddr;

use kibotos_import::mock::Mock;

#[tokio::main]
async fn main() -> std::io::Result<()> {
    let mut args = std::env::args().skip(1);
    let addr: SocketAddr = args
        .next()
        .unwrap_or_else(|| "127.0.0.1:38160".to_owned())
        .parse()
        .map_err(std::io::Error::other)?;
    let token = std::env::var("KIBOTOS_MOCK_TOKEN").unwrap_or_else(|_| "bbtoken".to_owned());
    let mock = Mock::serve(addr, &token).await?;
    println!("mock Bitbucket on {}", mock.url());
    tokio::signal::ctrl_c().await?;
    Ok(())
}
