use laravel::config::Section;

/// The app's own settings.
#[derive(Debug, Clone, Section)]
pub struct Settings {
    /// Hostnames, besides localhost, that MCP, logs and restart answer to, separated by commas.
    #[env("HOMELAB_CONSOLE_MCP_ALLOWED_HOSTS", default = "")]
    pub mcp_allowed_hosts: String,

    /// Restart is on unless this is `false`.
    #[env("HOMELAB_CONSOLE_RESTART_ENABLED", default = "true")]
    pub restart_enabled: String,

    /// The node label read for a node's role; blank for the default.
    #[env("HOMELAB_CONSOLE_NODE_ROLE_LABEL", default = "")]
    pub node_role_label: String,

    /// A kubeconfig file to use instead of the pod's credentials or the standard kubeconfig.
    #[env("HOMELAB_CONSOLE_KUBECONFIG", default = "")]
    pub kubeconfig: String,
}

impl Settings {
    /// Only an explicit `false` turns restart off.
    pub fn restarts(&self) -> bool {
        !self.restart_enabled.trim().eq_ignore_ascii_case("false")
    }

    /// Whether logs, restart and MCP answer a request made to `host`: localhost always, and the
    /// allowed hosts.
    pub fn allows_host(&self, host: &str) -> bool {
        let plain = |host: &str| host.trim_matches(['[', ']']).to_lowercase();
        let host = plain(host);

        ["localhost", "127.0.0.1", "::1"].contains(&host.as_str())
            || self
                .mcp_allowed_hosts
                .split(',')
                .any(|allowed| !allowed.trim().is_empty() && plain(allowed.trim()) == host)
    }
}
