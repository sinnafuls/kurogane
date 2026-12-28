//! What someone may do with one server. The TypeScript list is generated from this one.

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

macro_rules! permissions {
    // `tt`, because utoipa does not see a rename passed on as a `literal`.
    ($($(#[$about:meta])* $name:ident = $text:tt,)+) => {
        #[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize, ToSchema)]
        pub enum Permission {
            $($(#[$about])* #[serde(rename = $text)] $name,)+
        }

        impl Permission {
            pub const ALL: &[Self] = &[$(Self::$name),+];

            /// The permission of that name, if there is one.
            #[must_use]
            pub fn parse(name: &str) -> Option<Self> {
                Self::ALL.iter().copied().find(|known| known.as_str() == name)
            }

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
    /// List and download.
    FilesRead = "files.read",
    /// Create, change, move, delete, and pack or unpack archives.
    FilesWrite = "files.write",
    /// Sign in over SFTP. What can be done there follows from the other two.
    FilesSftp = "files.sftp",
    /// See the startup command and the settings of the template that are not hidden.
    StartupRead = "startup.read",
    /// Change the image and the settings the template allows.
    StartupWrite = "startup.write",
    /// Also change the startup command. Owners have it only when an admin grants it: whoever has
    /// it can run anything in the server's container and read its hidden settings.
    StartupCommand = "startup.command",
    ServerReinstall = "server.reinstall",
    ServerDelete = "server.delete",
}

/// How someone relates to a server. `None` of these means they may not know it exists.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Access {
    Admin,
    /// The owner, and what an admin granted them beyond what every owner may do.
    Owner(Vec<Permission>),
    /// Someone the owner shares the server with, and what they were granted.
    Member(Vec<Permission>),
}

impl Access {
    /// Only an admin deletes. Suspension blocks everything but looking at the server, except
    /// for admins.
    #[must_use]
    pub fn allows(&self, permission: Permission, suspended: bool) -> bool {
        match self {
            Self::Admin => true,
            Self::Owner(granted) => {
                !suspended
                    && match permission {
                        Permission::ServerDelete => false,
                        Permission::StartupCommand => granted.contains(&permission),
                        _ => true,
                    }
            }
            Self::Member(granted) => {
                !suspended
                    && permission != Permission::ServerDelete
                    && granted.contains(&permission)
            }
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
            assert_eq!(Permission::parse(permission.as_str()), Some(*permission));
        }
    }

    #[test]
    fn suspension_stops_owners_but_not_admins() {
        for permission in Permission::ALL {
            let owner = Access::Owner(vec![]);
            let owners = !matches!(
                permission,
                Permission::ServerDelete | Permission::StartupCommand
            );
            assert_eq!(owner.allows(*permission, false), owners);
            assert!(!owner.allows(*permission, true));
            assert!(Access::Admin.allows(*permission, true));
        }
    }

    #[test]
    fn an_owner_can_be_granted_the_command_but_not_deletion() {
        let owner = Access::Owner(Permission::ALL.to_vec());
        for permission in Permission::ALL {
            let may = *permission != Permission::ServerDelete;
            assert_eq!(owner.allows(*permission, false), may);
            assert!(!owner.allows(*permission, true));
        }
    }

    #[test]
    fn members_may_do_only_what_they_were_granted() {
        for granted in Permission::ALL {
            let member = Access::Member(vec![*granted]);
            for permission in Permission::ALL {
                let may = permission == granted && *permission != Permission::ServerDelete;
                assert_eq!(member.allows(*permission, false), may);
                assert!(!member.allows(*permission, true));
            }
        }
        assert_eq!(Permission::parse("files.everything"), None);
    }
}
