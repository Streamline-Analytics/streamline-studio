//! The macOS keyring setter reads the old password before updating it. A token
//! refresh already read that exact item. Retain its OS reference so rotation
//! needs no second password read. All access decisions stay with Keychain.
use super::{HashMap, Lazy, Mutex, KEYRING_SERVICE};
use security_framework::os::macos::{
    keychain::{SecKeychain, SecPreferencesDomain},
    keychain_item::SecKeychainItem,
};

static ITEMS: Lazy<Mutex<HashMap<String, SecKeychainItem>>> =
    Lazy::new(|| Mutex::new(HashMap::new()));

pub(super) fn is_refresh_token(key: &str) -> bool {
    key.rsplit_once(':')
        .is_some_and(|(_, field)| field.starts_with("entra_refresh_"))
}

pub(super) fn forget(key: &str) {
    if let Ok(mut items) = ITEMS.lock() {
        items.remove(key);
    }
}

pub(super) fn read(key: &str) -> Result<Option<String>, String> {
    forget(key);
    let keychain = SecKeychain::default_for_domain(SecPreferencesDomain::User)
        .map_err(|e| format!("Could not open the login Keychain. {e}"))?;
    match keychain.find_generic_password(KEYRING_SERVICE, key) {
        Ok((bytes, item)) => {
            let value = std::str::from_utf8(bytes.as_ref())
                .map_err(|_| "Invalid text in the saved Microsoft sign-in.")?;
            if let Ok(mut items) = ITEMS.lock() {
                items.insert(key.to_owned(), item);
            }
            Ok(Some(value.to_owned()))
        }
        Err(error) => match keyring::macos::decode_error(error) {
            keyring::Error::NoEntry => Ok(None),
            other => Err(format!("Keychain read failed. {other}")),
        },
    }
}

pub(super) fn update(key: &str, value: &str) -> Option<Result<(), String>> {
    let mut item = ITEMS.lock().ok()?.get(key)?.clone();
    Some(item.set_password(value.as_bytes()).map_err(|e| {
        // A rejected update must not fall through to creation or a second prompt.
        forget(key);
        if let Ok(mut cache) = super::SECRET_CACHE.lock() {
            cache.remove(key);
        }
        format!("Keychain update failed. {e}")
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{entra_sso::TAG_POWERBI, store};

    #[test]
    fn rotation_updates_the_original_login_keychain_item() {
        let id = format!("test-rotation-{}", uuid::Uuid::new_v4());
        let key = store::secret_key(&id, TAG_POWERBI);
        assert!(is_refresh_token(&key));
        assert!(!is_refresh_token(&store::secret_key(&id, "password")));
        store::store_secret(&id, TAG_POWERBI, "synthetic-first").unwrap();
        store::SECRET_CACHE.lock().unwrap().remove(&key);
        assert_eq!(
            store::try_load_secret(&id, TAG_POWERBI).unwrap().as_deref(),
            Some("synthetic-first")
        );
        assert!(ITEMS.lock().unwrap().contains_key(&key));
        store::store_secret(&id, TAG_POWERBI, "synthetic-next").unwrap();
        let saved = keyring::Entry::new(KEYRING_SERVICE, &key)
            .unwrap()
            .get_password();
        store::delete_secret_field(&id, TAG_POWERBI).unwrap();
        assert!(!ITEMS.lock().unwrap().contains_key(&key));
        assert_eq!(saved.unwrap(), "synthetic-next");
    }
}
