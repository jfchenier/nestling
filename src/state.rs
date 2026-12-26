use std::sync::Arc;

use serde::Serialize;
use sqlx::SqlitePool;
use tokio::sync::broadcast;

use crate::{limiter::Limiter, push::Push, sso::Sso};

#[derive(Debug, Clone)]
pub struct Config {
    /// Allow anyone to create an account. The first account (the admin) can always be created;
    /// otherwise admins create accounts.
    pub open_registration: bool,
    pub nara: NaraConfig,
}

#[derive(Debug, Clone)]
pub struct NaraConfig {
    pub api_key: String,
    pub auth_url: String,
    pub db_url: String,
    pub functions_url: String,
}

impl Default for NaraConfig {
    fn default() -> Self {
        // Public Firebase client configuration of the Nara Baby app
        // (from a reverse-engineered Python wrapper of Nara's API).
        NaraConfig {
            api_key: "AIzaSyApsJ5h5-JCjp9SJvWbHG4Fxq8NbxDW0EQ".into(),
            auth_url: "https://identitytoolkit.googleapis.com/v1/accounts:signInWithPassword".into(),
            db_url: "https://amazing-ripple-221320.firebaseio.com".into(),
            functions_url: "https://us-central1-amazing-ripple-221320.cloudfunctions.net/app".into(),
        }
    }
}

/// A change pushed to live clients over the family stream.
#[derive(Debug, Clone, Serialize)]
pub struct Change {
    #[serde(skip)]
    pub family_id: String,
    /// "event" | "timer" | "child" | "family" | "import"
    pub entity: &'static str,
    /// "created" | "updated" | "deleted"
    pub action: &'static str,
    pub data: serde_json::Value,
}

#[derive(Clone)]
pub struct AppState {
    pub db: SqlitePool,
    pub config: Arc<Config>,
    pub changes: broadcast::Sender<Change>,
    /// Notifications to phones, when set up.
    pub push: Option<Arc<Push>>,
    /// Failed sign-ins, to slow down password guessing.
    pub limiter: Arc<Limiter>,
    /// Single sign-on through OpenID Connect providers, when set up.
    pub sso: Option<Arc<Sso>>,
    /// Baby monitor: the phones' signalling inboxes (see `monitor`).
    pub monitor: Arc<crate::monitor::Hub>,
}

impl AppState {
    pub fn new(db: SqlitePool, config: Config) -> Self {
        let (changes, _) = broadcast::channel(256);
        AppState { db, config: Arc::new(config), changes, push: None, limiter: Arc::default(), sso: None, monitor: Arc::default() }
    }

    /// Turns on notifications to phones (timer changes are sent from now on).
    pub fn with_push(mut self, push: Push) -> Self {
        let push = Arc::new(push);
        self.push = Some(push.clone());
        crate::push::spawn(self.clone(), push.clone());
        crate::reminders::spawn(self.clone(), push);
        self
    }

    /// STUN/TURN servers for the baby monitor (see `monitor::Hub::ice_servers`).
    pub fn with_ice_servers(self, ice_servers: Vec<serde_json::Value>) -> Self {
        self.with_monitor(ice_servers, None)
    }

    /// The baby monitor's STUN/TURN servers and, when set up, the built-in relay (`turn`).
    pub fn with_monitor(mut self, ice_servers: Vec<serde_json::Value>, turn: Option<Arc<crate::turn::Turn>>) -> Self {
        self.monitor = Arc::new(crate::monitor::Hub::new(ice_servers, turn));
        self
    }

    /// Turns on single sign-on (see `sso`).
    pub fn with_sso(mut self, config: crate::sso::SsoConfig) -> Self {
        self.sso = Some(Sso::new(config));
        self
    }

    pub fn publish(&self, family_id: &str, entity: &'static str, action: &'static str, data: serde_json::Value) {
        // No receivers is fine.
        let _ = self.changes.send(Change { family_id: family_id.to_string(), entity, action, data });
    }
}
