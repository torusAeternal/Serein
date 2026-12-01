//! Sinister Stalk tracker: records recent user activity, invisible-mode detections,
//! status transitions, and nickname history for the DM profile panel.

use crate::State;
use model::Id;
use std::collections::HashMap;
use std::time::SystemTime;

const MAX_TRACKED_USERS: usize = 2000;
const MAX_NICK_HISTORY: usize = 15;

#[derive(Clone, Debug)]
pub struct SinisterConfig {
	pub stalk_enabled: bool,
	pub ghost_mode: bool,
	pub ghost_lock: bool,
	pub pending_return_to_zero_cue: bool,
	pub pending_requiem_cue: bool,
}

impl Default for SinisterConfig {
	fn default() -> Self {
		Self {
			stalk_enabled: true,
			ghost_mode: false,
			ghost_lock: false,
			pending_return_to_zero_cue: false,
			pending_requiem_cue: false,
		}
	}
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GhostLockVerdict {
	Allow,
	BlockSilent,
	BlockWarn,
}

pub fn ghost_lock_verdict(command: &crate::Command) -> GhostLockVerdict {
	use crate::{Command, user_actions, voice};
	match command {
		Command::Typing { .. } => GhostLockVerdict::BlockSilent,
		Command::Send { .. }
		| Command::VerifiedSend { .. }
		| Command::VerifiedUpload { .. }
		| Command::Forward { .. }
		| Command::Edit { .. }
		| Command::Delete { .. }
		| Command::Pin { .. }
		| Command::Reactions(_)
		| Command::Polls(_)
		| Command::Interaction(_)
		| Command::GroupAction { .. }
		| Command::ChannelAction { .. }
		| Command::ServerAction { .. }
		| Command::SendServerInvite { .. }
		| Command::JoinInvite { .. }
		| Command::CreateGuild { .. }
		| Command::CreatePost { .. }
		| Command::BadgeSettings { .. }
		| Command::EditProfile {
			changes: Some(_), ..
		}
		| Command::MessagingPermissions {
			change: Some(_), ..
		}
		| Command::ServerSettings { edit: Some(_), .. }
		| Command::GuildFolders(Some(_))
		| Command::GifFavorites {
			change: Some(_), ..
		} => GhostLockVerdict::BlockWarn,
		Command::UserAction { action, .. }
			if !matches!(
				action,
				user_actions::Action::LoadNote(_) | user_actions::Action::OpenDm(_)
			) =>
		{
			GhostLockVerdict::BlockWarn
		}
		Command::Voice(
			voice::Command::Ring { .. }
			| voice::Command::RingRecipient { .. }
			| voice::Command::Join { .. }
			| voice::Command::Leave { .. }
			| voice::Command::Decline { .. }
			| voice::Command::StartStream { .. }
			| voice::Command::WatchStream { .. },
		) => GhostLockVerdict::BlockWarn,
		_ => GhostLockVerdict::Allow,
	}
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActivityKind {
	Message,
	Typing,
	Voice,
}

impl ActivityKind {
	pub fn label_ru(self) -> &'static str {
		match self {
			Self::Message => "Сообщение",
			Self::Typing => "Печатал(а)",
			Self::Voice => "В войсе",
		}
	}
}

#[derive(Clone, Debug)]
pub struct ActivityRecord {
	pub when: SystemTime,
	pub kind: ActivityKind,
	pub location: String,
}

#[derive(Clone, Debug)]
pub struct StatusChange {
	pub when: SystemTime,
	pub from: String,
	pub to: String,
}

#[derive(Clone, Debug)]
pub struct NickEntry {
	pub when: SystemTime,
	pub name: String,
}

#[derive(Clone, Debug, Default)]
pub struct UserStalk {
	pub last_activity: Option<ActivityRecord>,
	pub last_invisible: Option<ActivityRecord>,
	pub last_known_status: Option<String>,
	pub last_status_change: Option<StatusChange>,
	pub current_name: Option<String>,
	pub nick_history: Vec<NickEntry>,
}

#[derive(Clone, Debug, Default)]
pub struct StalkTracker {
	pub users: HashMap<Id, UserStalk>,
}

impl StalkTracker {
	pub fn clear(&mut self) {
		self.users.clear();
	}

	pub fn get(&self, user: Id) -> Option<&UserStalk> {
		self.users.get(&user)
	}

	fn entry_mut(&mut self, user: Id) -> Option<&mut UserStalk> {
		if !self.users.contains_key(&user) && self.users.len() >= MAX_TRACKED_USERS {
			return None;
		}
		Some(self.users.entry(user).or_default())
	}

	pub fn observe_activity(
		&mut self,
		user: Id,
		kind: ActivityKind,
		location: String,
		is_offline: bool,
		when: SystemTime,
	) {
		let Some(entry) = self.entry_mut(user) else {
			return;
		};
		let record = ActivityRecord {
			when,
			kind,
			location,
		};
		if is_offline {
			entry.last_invisible = Some(record.clone());
		}
		entry.last_activity = Some(record);
	}

	pub fn observe_status(&mut self, user: Id, status: &str, when: SystemTime) {
		let Some(entry) = self.entry_mut(user) else {
			return;
		};
		let normalized = if status.is_empty() { "offline" } else { status };
		if let Some(prev) = &entry.last_known_status
			&& prev != normalized
		{
			entry.last_status_change = Some(StatusChange {
				when,
				from: prev.clone(),
				to: normalized.to_owned(),
			});
		}
		entry.last_known_status = Some(normalized.to_owned());
	}

	pub fn observe_name(&mut self, user: Id, name: &str, when: SystemTime) {
		let trimmed = name.trim();
		if trimmed.is_empty() {
			return;
		}
		let Some(entry) = self.entry_mut(user) else {
			return;
		};
		match &entry.current_name {
			Some(prev) if prev == trimmed => {}
			Some(prev) => {
				let old = prev.clone();
				if entry.nick_history.len() >= MAX_NICK_HISTORY {
					entry.nick_history.remove(0);
				}
				entry.nick_history.push(NickEntry { when, name: old });
				entry.current_name = Some(trimmed.to_owned());
			}
			None => {
				entry.current_name = Some(trimmed.to_owned());
			}
		}
	}
}

impl State {
	pub fn is_user_offline(&self, user: Id) -> bool {
		!matches!(
			self.presence_for(user).and_then(|p| p.status.as_deref()),
			Some("online" | "idle" | "dnd")
		)
	}

	pub(crate) fn describe_channel_location(&self, channel_id: Id) -> String {
		let Some(channel) = self
			.channel_index(channel_id)
			.and_then(|idx| self.channels.get(idx))
		else {
			return "Неизвестный канал".to_owned();
		};
		if let Some(guild_id) = channel.guild {
			let guild_name = self
				.guilds
				.iter()
				.find(|g| g.id == guild_id)
				.map_or("Сервер", |g| g.name.as_str());
			format!("#{} · {}", channel.name, guild_name)
		} else if channel.kind == 1 {
			"ЛС".to_owned()
		} else if !channel.name.is_empty() {
			channel.name.clone()
		} else {
			"Группа ЛС".to_owned()
		}
	}

	pub(crate) fn record_stalk_activity(&mut self, user: Id, kind: ActivityKind, channel: Id) {
		if !self.sinister.stalk_enabled {
			return;
		}
		if self.user.as_ref().is_some_and(|u| u.id == user) {
			return;
		}
		let is_offline = self.is_user_offline(user);
		let location = self.describe_channel_location(channel);
		self.stalk
			.observe_activity(user, kind, location, is_offline, SystemTime::now());
	}

	pub(crate) fn record_stalk_name(&mut self, user: Id, name: &str) {
		if !self.sinister.stalk_enabled {
			return;
		}
		if self.user.as_ref().is_some_and(|u| u.id == user) {
			return;
		}
		self.stalk.observe_name(user, name, SystemTime::now());
	}
}
