//! The order of servers, folders and channels, and moving them.

use std::collections::HashSet;

use super::Store;
use crabcord_api::Snowflake;
use crabcord_api::models::*;
use crabcord_api::proto::GuildFolder;

impl Store {
    /// Orders guilds by the user's folders. Guilds missing from the folder
    /// list (just joined) go first, as Discord does.
    pub(super) fn apply_guild_order(&mut self) {
        let in_folders: Vec<Snowflake> = self
            .settings
            .guild_folders
            .iter()
            .flat_map(|f| f.guild_ids.iter().copied())
            .filter(|id| self.guilds.contains_key(id))
            .collect();
        let mut order: Vec<Snowflake> = self
            .guild_order
            .iter()
            .copied()
            .filter(|id| !in_folders.contains(id))
            .collect();
        order.extend(in_folders);
        self.guild_order = order;
    }

    /// The rail as Discord stores it: every server, alone or in a folder,
    /// in order.
    fn rail_folders(&self) -> Vec<GuildFolder> {
        self.rail_entries()
            .into_iter()
            .map(|entry| match entry {
                RailEntry::Guild(id) => GuildFolder {
                    guild_ids: vec![id],
                    ..Default::default()
                },
                RailEntry::Folder {
                    id,
                    name,
                    color,
                    guilds,
                } => GuildFolder {
                    id: Some(id),
                    name,
                    color,
                    guild_ids: guilds,
                },
            })
            .collect()
    }

    /// Puts `folders` in place as the rail's order.
    fn set_rail(&mut self, folders: Vec<GuildFolder>) {
        self.guild_order = folders
            .iter()
            .flat_map(|folder| folder.guild_ids.iter().copied())
            .collect();
        self.settings.guild_folders = folders;
    }

    /// Moves a server to just before `before`: into `before`'s folder if
    /// it's in one, out of its own folder otherwise. Returns the rail's
    /// new order, for Discord to keep.
    pub fn move_guild(&mut self, guild: Snowflake, before: Snowflake) -> Option<Vec<GuildFolder>> {
        if guild == before {
            return None;
        }
        let mut folders = self.rail_folders();
        for folder in &mut folders {
            folder.guild_ids.retain(|id| *id != guild);
        }
        folders.retain(|folder| !folder.guild_ids.is_empty());
        let target = folders
            .iter()
            .position(|folder| folder.guild_ids.contains(&before))?;
        let folder = &mut folders[target];
        if folder.id.is_some() {
            let at = folder.guild_ids.iter().position(|id| *id == before)?;
            folder.guild_ids.insert(at, guild);
        } else {
            folders.insert(
                target,
                GuildFolder {
                    guild_ids: vec![guild],
                    ..Default::default()
                },
            );
        }
        self.set_rail(folders.clone());
        Some(folders)
    }

    /// Moves a server out to just before `folder`. Returns the rail's new
    /// order.
    pub fn move_guild_before_folder(
        &mut self,
        guild: Snowflake,
        folder: i64,
    ) -> Option<Vec<GuildFolder>> {
        let mut folders = self.rail_folders();
        for unit in &mut folders {
            unit.guild_ids.retain(|id| *id != guild);
        }
        folders.retain(|unit| !unit.guild_ids.is_empty());
        let target = folders.iter().position(|unit| unit.id == Some(folder))?;
        folders.insert(
            target,
            GuildFolder {
                guild_ids: vec![guild],
                ..Default::default()
            },
        );
        self.set_rail(folders.clone());
        Some(folders)
    }

    /// Moves a whole folder to just before the server `before` (or before
    /// the folder it's in). Returns the rail's new order.
    pub fn move_folder(&mut self, folder: i64, before: Snowflake) -> Option<Vec<GuildFolder>> {
        let mut folders = self.rail_folders();
        let from = folders.iter().position(|f| f.id == Some(folder))?;
        if folders[from].guild_ids.contains(&before) {
            return None;
        }
        let moving = folders.remove(from);
        let target = folders.iter().position(|f| f.guild_ids.contains(&before))?;
        folders.insert(target, moving);
        self.set_rail(folders.clone());
        Some(folders)
    }

    /// Moves a channel to just before `before`, in `before`'s category, or
    /// a category before another. Returns each moved channel's new
    /// position and category, for Discord to keep.
    pub fn move_channel(
        &mut self,
        channel: Snowflake,
        before: Snowflake,
    ) -> Option<Vec<(Snowflake, i32, Option<Snowflake>)>> {
        let target = self.channels.get(&before)?;
        let guild = target.guild_id?;
        let dragged = self.channels.get(&channel)?;
        if channel == before || dragged.guild_id != Some(guild) {
            return None;
        }
        let categories = dragged.kind == ChannelType::GuildCategory;
        if categories != (target.kind == ChannelType::GuildCategory) {
            return None;
        }
        let parent = if categories { None } else { target.parent_id };
        let mut siblings: Vec<Snowflake> = if categories {
            self.channel_groups(guild)
                .iter()
                .filter_map(|group| group.category.map(|c| c.id))
                .collect()
        } else {
            self.channel_groups(guild)
                .iter()
                .find(|group| group.category.map(|c| c.id) == parent)?
                .channels
                .iter()
                .map(|c| c.id)
                .collect()
        };
        siblings.retain(|id| *id != channel);
        let at = siblings.iter().position(|id| *id == before)?;
        siblings.insert(at, channel);
        let arrangement: Vec<(Snowflake, i32, Option<Snowflake>)> = siblings
            .iter()
            .enumerate()
            .map(|(position, id)| (*id, position as i32, parent))
            .collect();
        for (id, position, parent) in &arrangement {
            if let Some(channel) = self.channels.get_mut(id) {
                channel.position = *position;
                if !categories {
                    channel.parent_id = *parent;
                }
            }
        }
        Some(arrangement)
    }

    /// The rail layout: folders with more than one guild or a name, and
    /// loose guilds, in display order.
    pub fn rail_entries(&self) -> Vec<RailEntry> {
        let mut entries = Vec::new();
        let mut placed = HashSet::new();
        let folders = &self.settings.guild_folders;
        for id in &self.guild_order {
            if placed.contains(id) {
                continue;
            }
            if let Some(folder) = folders.iter().find(|f| f.guild_ids.contains(id))
                && let Some(folder_id) = folder.id
            {
                let guilds: Vec<Snowflake> = folder
                    .guild_ids
                    .iter()
                    .copied()
                    .filter(|g| self.guilds.contains_key(g))
                    .collect();
                placed.extend(guilds.iter().copied());
                entries.push(RailEntry::Folder {
                    id: folder_id,
                    name: folder.name.clone(),
                    color: folder.color,
                    guilds,
                });
            } else {
                placed.insert(*id);
                entries.push(RailEntry::Guild(*id));
            }
        }
        entries
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RailEntry {
    Guild(Snowflake),
    Folder {
        id: i64,
        name: Option<String>,
        color: Option<u32>,
        guilds: Vec<Snowflake>,
    },
}
