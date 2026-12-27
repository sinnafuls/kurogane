//! What someone may do with one server. The TypeScript list is generated from this one.

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

macro_rules! permissions {
    // `tt`, because utoipa does not see a rename passed on as a `literal`.
    ($($name:ident = $text:tt,)+) => {
        #[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize, ToSchema)]
        pub enum Permission {
            $(#[serde(rename = $text)] $name,)+
        }

        impl Permission {
            pub const ALL: &[Self] = &[$(Self::$name),+];

            #[must_use]
            pub fn as_str(self) -> &'static str {
                match self { $(Self::$name => $text),+ }
            }
        }
    };
}

permissions! {
    ConsoleRead = "console.read",
    ConsoleWrite = "console.write",
    PowerStart = "power.start",
    PowerStop = "power.stop",
    PowerRestart = "power.restart",
    PowerKill = "power.kill",
    ServerReinstall = "server.reinstall",
    ServerDelete = "server.delete",
}

/// How someone relates to a server. `None` of these means they may not know it exists.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Access {
    Admin,
    Owner,
}

impl Access {
    /// Only an admin deletes. Suspension blocks everything but looking at the server, except
    /// for admins.
    #[must_use]
    pub fn allows(self, permission: Permission, suspended: bool) -> bool {
        match self {
            Self::Admin => true,
            Self::Owner => !suspended && permission != Permission::ServerDelete,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Access, Permission};

    #[test]
    fn the_api_document_has_the_serialised_names() {
        let schema = serde_json::to_value(<Permission as utoipa::PartialSchema>::schema());
        let names: Vec<_> = Permission::ALL.iter().map(|p| p.as_str()).collect();
        assert_eq!(
            schema.expect("serialises")["enum"],
            serde_json::json!(names)
        );
    }

    #[test]
    fn names_match_the_serialised_form() {
        for permission in Permission::ALL {
            let json = serde_json::to_string(permission).expect("serialises");
            assert_eq!(json, format!("\"{}\"", permission.as_str()));
        }
    }

    #[test]
    fn suspension_stops_owners_but_not_admins() {
        for permission in Permission::ALL {
            let owners = *permission != Permission::ServerDelete;
            assert_eq!(Access::Owner.allows(*permission, false), owners);
            assert!(!Access::Owner.allows(*permission, true));
            assert!(Access::Admin.allows(*permission, true));
        }
    }
}
