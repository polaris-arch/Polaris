//! Local synthetic UI only. No AppRuntime, profile, Core, or production command.
use i_slint_backend_testing::{mcp_server, TestingBackend, TestingBackendOptions};
use slint::ComponentHandle;

slint::include_modules!();

fn main() -> Result<(), Box<dyn std::error::Error>> {
    if !cfg!(debug_assertions) {
        return Err("MCP fixture is debug-only".into());
    }
    if std::env::var("SLINT_MCP_HOST").as_deref() != Ok("127.0.0.1")
        || std::env::var("SLINT_BACKEND").as_deref() != Ok("headless-software")
    {
        return Err("set SLINT_MCP_HOST=127.0.0.1 and SLINT_BACKEND=headless-software".into());
    }
    let port = std::env::var("SLINT_MCP_PORT")?.parse::<u16>()?;
    if port < 1024 {
        return Err("use an unprivileged loopback port".into());
    }
    // With no native window backend compiled, Slint's default selector cannot
    // create a platform. Use its official testing platform directly instead.
    slint::platform::set_platform(Box::new(TestingBackend::new(TestingBackendOptions {
        mock_time: false,
        threading: true,
        renderer_name: Some("software".into()),
    })))?;
    mcp_server::init()?;
    McpFixture::new()?.run()?;
    Ok(())
}
