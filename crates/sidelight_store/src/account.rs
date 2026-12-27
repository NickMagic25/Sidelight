//! One saved Apple account: what a sign-in leaves to reach Apple's developer services without the password.

use serde::{Deserialize, Serialize};
use sidelight_core::auth::{Account, tidied};
use sidelight_core::developer::DeveloperSession;
use sidelight_core::routes::Route;
use sidelight_core::{Error, asked_again};

/// Fields are written in this order.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GsaAccount {
    pub(crate) email: String,
    first_name: String,
    adsid: String, // Apple's "alternate DSID"
    xcode_gs_token: String,
    /// The team apps are signed for, empty for none; missing in the oldest files.
    #[serde(default)]
    pub(crate) team_id: String,
    /// The route it signed in through; none in older files, whose accounts all use the active one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) route: Option<Route>,
}

impl GsaAccount {
    pub fn new(
        email: String,
        first_name: String,
        adsid: String,
        xcode_gs_token: String,
        team_id: String,
    ) -> Self {
        Self {
            email: tidied(&email),
            first_name,
            adsid,
            xcode_gs_token,
            team_id,
            route: None,
        }
    }

    pub fn email(&self) -> &String {
        &self.email
    }

    pub fn first_name(&self) -> &String {
        &self.first_name
    }

    pub fn adsid(&self) -> &String {
        &self.adsid
    }

    pub fn xcode_gs_token(&self) -> &String {
        &self.xcode_gs_token
    }

    pub fn team_id(&self) -> &String {
        &self.team_id
    }

    pub fn route(&self) -> Option<&Route> {
        self.route.as_ref()
    }
}

/// A fresh sign-in made an account to save (`AccountStore::save_sign_in`), with its first team (if any), and the route
/// it went through.
pub async fn account_from_session(
    email: String,
    account: Account,
) -> Result<(GsaAccount, Route), Error> {
    let first_name = account.get_name().0;
    let session = DeveloperSession::using_account(account).await?;
    let teams = asked_again(async || session.qh_list_teams().await).await?;
    let team_id = teams.teams.first().map(|team| team.team_id.clone());
    let account = GsaAccount::new(
        email,
        first_name,
        session.adsid().clone(),
        session.xcode_gs_token().clone(),
        team_id.unwrap_or_default(),
    );
    Ok((account, session.route().await))
}

#[cfg(test)]
mod tests {
    /// Saved as Apple was asked, so signing in again finds the same account.
    #[test]
    fn an_account_is_saved_under_its_tidied_address() {
        let pasted = "\u{202a}name@example.com ".to_string();
        let [name, id, token, team] = ["", "", "", ""].map(String::from);
        let saved = super::GsaAccount::new(pasted, name, id, token, team);
        assert_eq!(saved.email(), "name@example.com");
    }
}
