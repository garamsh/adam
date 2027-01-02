//! What a seal binds: every field of a secret but its value, as sluice's ADR 0004 has it.

use serde::{Deserialize, Serialize};

/// Begins the info of a secret's value.
pub const VALUE_LABEL: &str = "sluice secret value v1";

/// The fields of a secret that a seal binds.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Fields {
    /// Who owns the secret.
    pub caller: String,
    /// Its name among the caller's secrets.
    pub name: String,
    /// The hosts that it is put in for.
    pub hosts: Vec<String>,
    /// The path that it is narrowed to, empty for none.
    pub path_prefix: String,
    /// Whether it may be put in a request's body.
    pub body: bool,
    /// Whether it may be put in a URL's query.
    pub query: bool,
    /// As the secret states it, empty for a fixed value.
    pub provider: String,
    /// Bound for the provider `githubApp` alone.
    pub github_app: Option<GitHubApp>,
    /// Bound for the provider `oauthRefresh` alone.
    pub oauth_refresh: Option<OauthRefresh>,
    /// Bound for the provider `llm` alone.
    pub llm: Option<Llm>,
}

/// A `githubApp` secret's App.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct GitHubApp {
    /// The App.
    pub app_id: i64,
    /// Its installation.
    pub installation_id: i64,
    /// The API, empty for the usual one.
    pub api: String,
}

/// An `oauthRefresh` secret's token endpoint and client, without its client secret.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct OauthRefresh {
    /// The token endpoint.
    pub token_url: String,
    /// The client.
    pub client_id: String,
    /// How the client proves who it is.
    pub client_auth: String,
    /// The scope, empty for none.
    pub scope: String,
}

/// An `llm` secret's model API and allowed models.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Llm {
    /// Whose API it is.
    pub provider: String,
    /// The path the API is under, empty for none.
    pub base_path: String,
    /// The header the key goes in, empty for the usual one.
    pub key_header: String,
    /// Whether tools that run at the provider are allowed, empty for the usual.
    pub remote_tools: String,
    /// The models that may be asked.
    pub allowed_models: Vec<String>,
}

// RFC 8785 sorts the members of an object by their names. The structures below are written in the
// order of their fields, which is that one. Its strings and integers are those of `serde_json`.

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Bound<'a> {
    body: bool,
    caller: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    github_app: Option<App<'a>>,
    hosts: Vec<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    llm: Option<Model<'a>>,
    name: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    oauth_refresh: Option<Refresh<'a>>,
    #[serde(skip_serializing_if = "str::is_empty")]
    path_prefix: &'a str,
    provider: &'a str,
    query: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct App<'a> {
    #[serde(skip_serializing_if = "str::is_empty")]
    api: &'a str,
    app_id: i64,
    installation_id: i64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Refresh<'a> {
    client_auth: &'a str,
    client_id: &'a str,
    #[serde(skip_serializing_if = "str::is_empty")]
    scope: &'a str,
    token_url: &'a str,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Model<'a> {
    allowed_models: Vec<&'a str>,
    #[serde(skip_serializing_if = "str::is_empty")]
    base_path: &'a str,
    #[serde(skip_serializing_if = "str::is_empty")]
    key_header: &'a str,
    limits: Limits,
    provider: &'a str,
    #[serde(skip_serializing_if = "str::is_empty")]
    remote_tools: &'a str,
}

/// A secret has none; a value sealed when it could state one has the info it had.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Limits {
    requests_per_minute: u8,
    tokens_per_day: u8,
}

fn sorted(strings: &[String]) -> Vec<&str> {
    let mut out: Vec<&str> = strings.iter().map(String::as_str).collect();
    out.sort_unstable();
    out
}

impl Fields {
    /// The HPKE info of a value sealed under `label`: the label, a zero byte, and the RFC 8785
    /// encoding of the fields.
    ///
    /// # Errors
    ///
    /// When the encoding fails, which it does not for any fields.
    pub fn info(&self, label: &str) -> Result<Vec<u8>, serde_json::Error> {
        let provider = match self.provider.as_str() {
            "" => "fixed",
            provider => provider,
        };
        let bound = Bound {
            body: self.body,
            caller: &self.caller,
            github_app: self
                .github_app
                .as_ref()
                .filter(|_| provider == "githubApp")
                .map(|app| App {
                    api: &app.api,
                    app_id: app.app_id,
                    installation_id: app.installation_id,
                }),
            hosts: sorted(&self.hosts),
            llm: self
                .llm
                .as_ref()
                .filter(|_| provider == "llm")
                .map(|llm| Model {
                    allowed_models: sorted(&llm.allowed_models),
                    base_path: &llm.base_path,
                    key_header: &llm.key_header,
                    limits: Limits {
                        requests_per_minute: 0,
                        tokens_per_day: 0,
                    },
                    provider: &llm.provider,
                    remote_tools: &llm.remote_tools,
                }),
            name: &self.name,
            oauth_refresh: self
                .oauth_refresh
                .as_ref()
                .filter(|_| provider == "oauthRefresh")
                .map(|oauth| Refresh {
                    client_auth: &oauth.client_auth,
                    client_id: &oauth.client_id,
                    scope: &oauth.scope,
                    token_url: &oauth.token_url,
                }),
            path_prefix: &self.path_prefix,
            provider,
            query: self.query,
        };
        let mut info = label.as_bytes().to_vec();
        info.push(0);
        serde_json::to_writer(&mut info, &bound)?;
        Ok(info)
    }
}
