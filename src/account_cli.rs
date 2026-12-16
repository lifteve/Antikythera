use antikythera::account::AccountClient;
use clap::Subcommand;

#[derive(Subcommand)]
pub enum AccountAction {
    /// Create keys locally and submit an enrollment for operator approval.
    Register,
    /// Check the status of this account slot's enrollment.
    Status,
    /// Authenticate with a one-use challenge and verify the account identity.
    Login,
    /// Read account identity after authenticating.
    Me,
    /// Replace the authentication key; keep the existing conversation key.
    Rotate,
}

pub async fn run(relay: &str, slot: &str, action: AccountAction) -> anyhow::Result<()> {
    let client = AccountClient::new(relay, slot)?;
    match action {
        AccountAction::Register => crate::print_json(&client.register().await?),
        AccountAction::Status => crate::print_json(&client.registration_status().await?),
        AccountAction::Login => crate::print_json(&client.login().await?),
        AccountAction::Me => crate::print_json(&client.me().await?),
        AccountAction::Rotate => crate::print_json(&client.rotate().await?),
    }
}
