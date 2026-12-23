//! KWallet over its D-Bus interface, for KDE sessions without Secret Service.
//!
//! Only a wallet daemon which already runs with the wallet open is used, as DBeaver's `KWalletBus`
//! does: nothing is started, created or unlocked.

use bobr_core::credentials::{Secret, SecretStore, StoreUnavailable};
use zbus::blocking::Connection;
use zbus::blocking::fdo::DBusProxy;
use zbus::names::BusName;
use zbus::zvariant::{DynamicDeserialize, DynamicType};

const INTERFACE: &str = "org.kde.KWallet";
const APPLICATION: &str = "Bobr";
/// The folder of Bobr's own passwords.
const FOLDER: &str = "Bobr";
/// The daemons and their object paths, newest first.
const DAEMONS: [(&str, &str); 3] = [
    ("org.kde.kwalletd6", "/modules/kwalletd6"),
    ("org.kde.kwalletd5", "/modules/kwalletd5"),
    ("org.kde.ksecretd", "/ksecretd"),
];
/// Where DBeaver may have its master password: its own entry, then those it wrote through
/// Secret Service, as folder and entry.
const DBEAVER_ENTRIES: [(&str, &str); 3] = [
    ("DBeaver", "secure-storage"),
    ("Secret Service", "DBeaver secure storage password"),
    ("Secret Service", "Equinox master password"),
];

/// An open wallet.
pub struct KWallet {
    connection: Connection,
    service: &'static str,
    path: &'static str,
    handle: i32,
}

/// The KWallet of a KDE session as the store of Bobr's passwords.
pub(crate) fn session_store() -> Option<KWallet> {
    KWallet::session().ok().flatten()
}

fn is_kde() -> bool {
    std::env::var("KDE_FULL_SESSION").is_ok_and(|value| value.eq_ignore_ascii_case("true"))
        || std::env::var("XDG_CURRENT_DESKTOP").is_ok_and(|desktop| {
            desktop
                .split(':')
                .any(|name| name.eq_ignore_ascii_case("KDE"))
        })
}

impl KWallet {
    /// The wallet of the current desktop session; `None` outside KDE and when no wallet is open.
    pub fn session() -> Result<Option<Self>, StoreUnavailable> {
        if !is_kde() {
            return Ok(None);
        }
        Self::open(Connection::session().map_err(|_| StoreUnavailable)?)
    }

    /// The wallet on this bus; `None` when no daemon runs or its wallet is closed.
    pub fn open(connection: Connection) -> Result<Option<Self>, StoreUnavailable> {
        let bus = DBusProxy::new(&connection).map_err(|_| StoreUnavailable)?;
        let running = DAEMONS.into_iter().find(|(service, _)| {
            BusName::try_from(*service).is_ok_and(|name| bus.name_has_owner(name).unwrap_or(false))
        });
        let Some((service, path)) = running else {
            return Ok(None);
        };
        let mut wallet = KWallet {
            connection,
            service,
            path,
            handle: -1,
        };
        let name: String = wallet.call("networkWallet", &())?;
        if name.is_empty() || !wallet.call::<_, bool>("isOpen", &(name.as_str(),))? {
            return Ok(None);
        }
        // No window to attach a dialog to.
        wallet.handle = wallet.call("open", &(name.as_str(), 0i64, APPLICATION))?;
        if wallet.handle < 0 {
            return Err(StoreUnavailable);
        }
        Ok(Some(wallet))
    }

    /// The reply is dropped on error: it can hold the secret.
    fn call<B, R>(&self, method: &str, body: &B) -> Result<R, StoreUnavailable>
    where
        B: zbus::export::serde::ser::Serialize + DynamicType,
        R: for<'d> DynamicDeserialize<'d>,
    {
        self.connection
            .call_method(Some(self.service), self.path, Some(INTERFACE), method, body)
            .and_then(|reply| reply.body().deserialize())
            .map_err(|_| StoreUnavailable)
    }

    fn read(&self, folder: &str, entry: &str) -> Result<Option<Secret>, StoreUnavailable> {
        let at = (self.handle, folder, entry, APPLICATION);
        if !self.call::<_, bool>("hasEntry", &at)? {
            return Ok(None);
        }
        Ok(Some(Secret::new(
            self.call::<_, String>("readPassword", &at)?,
        )))
    }

    /// The master password of DBeaver's secure storage, if it is in the wallet.
    pub fn dbeaver_master_password(&self) -> Result<Option<Secret>, StoreUnavailable> {
        for (folder, entry) in DBEAVER_ENTRIES {
            if let Some(value) = self.read(folder, entry)? {
                return Ok(Some(value));
            }
        }
        Ok(None)
    }
}

impl SecretStore for KWallet {
    fn set(&self, account: &str, secret: &Secret) -> Result<(), StoreUnavailable> {
        let folder = (self.handle, FOLDER, APPLICATION);
        if !self.call::<_, bool>("hasFolder", &folder)?
            && !self.call::<_, bool>("createFolder", &folder)?
        {
            return Err(StoreUnavailable);
        }
        let entry = (self.handle, FOLDER, account, secret.expose(), APPLICATION);
        match self.call::<_, i32>("writePassword", &entry)? {
            0 => Ok(()),
            _ => Err(StoreUnavailable),
        }
    }

    fn get(&self, account: &str) -> Result<Option<Secret>, StoreUnavailable> {
        self.read(FOLDER, account)
    }

    fn delete(&self, account: &str) -> Result<(), StoreUnavailable> {
        let entry = (self.handle, FOLDER, account, APPLICATION);
        if !self.call::<_, bool>("hasEntry", &entry)? {
            return Ok(());
        }
        match self.call::<_, i32>("removeEntry", &entry)? {
            0 => Ok(()),
            _ => Err(StoreUnavailable),
        }
    }
}
