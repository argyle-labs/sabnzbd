plugin_toolkit::instrument::bootstrap!();

use plugin_toolkit::plugin::PluginServer;

fn main() -> plugin_toolkit::anyhow::Result<()> {
    PluginServer::named("sabnzbd", plugin_toolkit::plugin_version!())
        .tools(["sabnzbd."])
        .service(sabnzbd::SabnzbdBackend::new("sabnzbd"))
        .download(sabnzbd::download::SabDownloads)
        .diagnostics(sabnzbd::diagnostics::SabDiagnostics)
        .instance_config::<sabnzbd::instance::SabnzbdInstance>()
        .serve()
}
