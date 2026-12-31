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
    /// See the list of backups and where they are stored.
    BackupsRead = "backups.read",
    BackupsCreate = "backups.create",
    /// Replace every file of the server with those of a backup.
    BackupsRestore = "backups.restore",
    /// Download backups, which hold every file of the server.
    BackupsDownload = "backups.download",
    /// Delete, rename and lock backups.
    BackupsDelete = "backups.delete",
    /// Choose where new backups are stored.
    BackupsSettings = "backups.settings",
    SchedulesRead = "schedules.read",
    /// Change schedules. What is in one also takes the permission to do it by hand.
    SchedulesWrite = "schedules.write",
    /// Add, change and delete the server's resource alerts.
    AlertsWrite = "alerts.write",
    /// See the server's ports.
    NetworkRead = "network.read",
    /// Add and remove ports up to the limit, and choose the primary one.
    NetworkWrite = "network.write",
    /// See the databases, without their passwords.
    DatabasesRead = "databases.read",
    /// Create and delete databases.
    DatabasesWrite = "databases.write",
    /// See and renew the passwords of databases.
    DatabasesPassword = "databases.password",
    /// Install, update and remove mods, plugins and modpacks.
    ModsInstall = "mods.install",
    /// Add and remove the people the server is shared with, and change what they may do.
    MembersManage = "members.manage",
    /// See who did what on the server.
    ActivityRead = "activity.read",
    ServerRename = "server.rename",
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

    /// Whether they may give someone this permission on the server. Nobody gives what they do
    /// not have, only an admin gives the startup command, and deleting is never given.
    #[must_use]
    pub fn may_grant(&self, permission: Permission, suspended: bool) -> bool {
        self.allows(Permission::MembersManage, suspended)
            && self.allows(permission, suspended)
            && match permission {
                Permission::ServerDelete => false,
                Permission::StartupCommand => matches!(self, Self::Admin),
                _ => true,
            }
    }

    /// Whether they may take this permission from a member.
    #[must_use]
    pub fn may_take(&self, permission: Permission, suspended: bool) -> bool {
        self.allows(Permission::MembersManage, suspended)
            && match self {
                Self::Admin | Self::Owner(_) => true,
                Self::Member(granted) => granted.contains(&permission),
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
    fn nobody_grants_what_they_do_not_have() {
        use Permission::{FilesRead, FilesWrite, MembersManage, ServerDelete, StartupCommand};
        let all = Permission::ALL.to_vec();
        for access in [Access::Owner(all.clone()), Access::Member(all)] {
            for permission in Permission::ALL {
                let may = !matches!(permission, ServerDelete | StartupCommand);
                assert_eq!(access.may_grant(*permission, false), may);
                assert!(!access.may_grant(*permission, true));
                assert!(!access.may_take(*permission, true));
            }
        }
        assert!(Access::Admin.may_grant(StartupCommand, true));
        assert!(!Access::Admin.may_grant(ServerDelete, false));
        assert!(Access::Owner(vec![]).may_take(StartupCommand, false));

        let manager = Access::Member(vec![MembersManage, FilesRead]);
        assert!(manager.may_grant(FilesRead, false) && manager.may_take(FilesRead, false));
        assert!(!manager.may_grant(FilesWrite, false) && !manager.may_take(FilesWrite, false));
        let reader = Access::Member(vec![FilesRead]);
        assert!(!reader.may_grant(FilesRead, false) && !reader.may_take(FilesRead, false));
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
