//! Saved accounts. Tokens live in the OS credential store; only the list of
//! account IDs and names is written to the config directory.

use std::path::PathBuf;

use anyhow::{Context as _, Result};
use crabcord_api::Snowflake;
use serde::{Deserialize, Serialize};

const KEYRING_SERVICE: &str = "CrabCord";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Account {
    pub id: Snowflake,
    pub name: String,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Accounts {
    pub accounts: Vec<Account>,
    pub active: Option<Snowflake>,
}

impl Accounts {
    fn path() -> Option<PathBuf> {
        Some(dirs::config_dir()?.join("crabcord").join("accounts.json"))
    }

    pub fn load() -> Self {
        let Some(bytes) = Self::path().and_then(|path| std::fs::read(path).ok()) else {
            return Self::default();
        };
        serde_json::from_slice(&bytes)
            .inspect_err(|err| tracing::warn!("couldn't read the saved accounts: {err}"))
            .unwrap_or_default()
    }

    fn save(&self) -> Result<()> {
        let path = Self::path().context("no config directory")?;
        std::fs::create_dir_all(path.parent().context("config path has no parent")?)?;
        std::fs::write(path, serde_json::to_vec_pretty(self)?)?;
        Ok(())
    }

    /// The token of the last used account, if it is still in the keyring.
    pub fn active_token(&self) -> Option<String> {
        let id = self.active?;
        entry(id).ok()?.get_password().ok()
    }

    pub fn add(&mut self, account: Account, token: &str) -> Result<()> {
        entry(account.id)?.set_password(token)?;
        self.active = Some(account.id);
        self.accounts.retain(|a| a.id != account.id);
        self.accounts.push(account);
        self.save()
    }

    /// Makes `id` the account opened on start, returning its token.
    pub fn activate(&mut self, id: Snowflake) -> Result<String> {
        let token = entry(id)?.get_password()?;
        self.active = Some(id);
        self.save()?;
        Ok(token)
    }

    pub fn update_token(&self, id: Snowflake, token: &str) -> Result<()> {
        entry(id)?.set_password(token)?;
        Ok(())
    }

    pub fn remove(&mut self, id: Snowflake) -> Result<()> {
        if let Ok(entry) = entry(id)
            && let Err(err) = entry.delete_credential()
            && !matches!(err, keyring::Error::NoEntry)
        {
            tracing::warn!("could not delete the saved token: {err}");
        }
        self.accounts.retain(|a| a.id != id);
        if self.active == Some(id) {
            self.active = None;
        }
        self.save()
    }
}

fn entry(id: Snowflake) -> Result<keyring::Entry> {
    Ok(keyring::Entry::new(KEYRING_SERVICE, &id.to_string())?)
}
