//! Wire protocol shared by server and client.
//!
//! Transport is QUIC. The client opens one bidirectional stream for control
//! messages (length-prefixed postcard frames) and sends voice as unreliable
//! QUIC datagrams.

use bytes::{BufMut, Bytes, BytesMut};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub const PROTOCOL_VERSION: u32 = 23;
/// Oldest protocol a peer may speak and still be let in. From this version on,
/// client and server negotiate capabilities (see [`Capabilities`]) instead of
/// demanding an exact match, so newer and older peers connect and only miss
/// each other's newer features. Version 22 and below are a hard cut: they
/// predate this negotiation and cannot be admitted.
///
/// The rules that keep this working (never relax them):
///   * A shipped `ClientMsg`/`ServerMsg` variant is frozen: never change its
///     fields. A new message is a new variant, appended at the END (postcard
///     numbers variants by order; a reordering would reinterpret old bytes).
///     A peer that meets a variant it doesn't know skips it (see
///     [`variant_index`]) instead of dropping the connection.
///   * The handshake messages `Hello` and `Welcome` may grow: append a field
///     at the end. postcard ignores trailing bytes, so an older reader drops
///     the new field; a newer reader must treat a missing trailing field as
///     "feature absent" (decode the known prefix, default the rest).
///   * New permission bits are always fine: `Permissions` stays a `u64`.
pub const MIN_PROTOCOL_VERSION: u32 = 23;
/// ALPN stays fixed across protocol versions so old clients still reach the
/// version check and get a readable error instead of a TLS failure.
pub const ALPN: &[u8] = b"voicechat/1";

/// Number of `ClientMsg` variants this build knows; a frame whose variant
/// index is at least this comes from a newer peer and is skipped, not treated
/// as corrupt. Update it (and the same for [`SERVER_MSG_VARIANTS`]) whenever a
/// variant is appended.
pub const CLIENT_MSG_VARIANTS: u32 = 68;
/// Number of `ServerMsg` variants this build knows; see [`CLIENT_MSG_VARIANTS`].
pub const SERVER_MSG_VARIANTS: u32 = 48;

/// The enum variant index an encoded `ClientMsg`/`ServerMsg` frame would decode
/// to, read without decoding the rest (postcard puts the variant index first
/// as a varint). Used to tell a message from a newer peer (index at or beyond
/// what this build knows) from a genuinely corrupt one.
pub fn variant_index(body: &[u8]) -> Option<u32> {
    postcard::take_from_bytes::<u32>(body).ok().map(|(v, _)| v)
}

/// Optional features a peer supports, exchanged in [`Hello`] and [`Welcome`].
/// Each side uses only the intersection, so a feature is active for a
/// connection only if both ends have its bit. New bits are appended over time;
/// an unknown bit from a newer peer is simply ignored, which is why a plain
/// `u64` is enough and never needs a layout change.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Capabilities(pub u64);

impl Capabilities {
    /// No optional features. A peer that sends this (or none at all) gets the
    /// frozen base protocol every version 23+ peer supports.
    pub const NONE: Self = Self(0);

    /// Everything this build knows; sent to the peer so it learns our side.
    pub const ALL: Self = Self(0);

    /// Whether every bit in `other` is set here.
    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    /// The features both sides support.
    pub const fn intersect(self, other: Self) -> Self {
        Self(self.0 & other.0)
    }
}
/// Deliberately not 9987, which TeamSpeak uses.
/// Why a stopping server closes the connection.
pub const SERVER_STOPPING: &str = "Server wird beendet";
pub const DEFAULT_PORT: u16 = 7744;
/// TLS server name the client always uses; certificates are pinned by fingerprint instead.
pub const SERVER_NAME: &str = "voicechat";
/// Largest frame a client accepts (server state snapshots can be large).
pub const MAX_FRAME_LEN: usize = 2 << 20;
/// Largest frame the server accepts from a client; a max-length text message fits easily.
pub const MAX_CLIENT_FRAME_LEN: usize = 24 * 1024;
/// Largest Opus frame (RFC 6716).
pub const MAX_OPUS_LEN: usize = 1275;
pub const MAX_PASSWORD_LEN: usize = 128;
pub const MAX_GROUP_NAME_LEN: usize = 32;
pub const MAX_GROUPS: usize = 32;
pub const MAX_KEY_DESCRIPTION_LEN: usize = 64;
pub const MAX_PRIVILEGE_KEYS: usize = 100;
pub const MAX_INVITES: usize = 100;
pub const MAX_FILE_NAME_LEN: usize = 128;
pub const MAX_TALK_POWER: u32 = 10_000;
/// `needed_talk_power` of a channel where nobody can talk, admins included
/// (AFK, waiting rooms).
pub const SILENT_CHANNEL: u32 = u32::MAX;

/// A valid `needed_talk_power`: a level up to [`MAX_TALK_POWER`] or silent.
pub fn valid_needed_talk_power(p: u32) -> bool {
    p <= MAX_TALK_POWER || p == SILENT_CHANNEL
}
pub const MAX_TALK_REQUEST_LEN: usize = 100;
/// Groups named in one of a channel's access lists.
pub const MAX_ACCESS_GROUPS: usize = 32;
pub const MAX_STATUS_LEN: usize = 80;
pub const MAX_ABOUT_LEN: usize = 500;
/// Profile pictures: PNG or JPEG, small enough for one control frame.
pub const MAX_AVATAR_BYTES: usize = 16 * 1024;
pub const MAX_AVATAR_SIZE_PX: u32 = 128;
/// Largest per-file limit an instance admin can allow.
pub const MAX_CONFIGURABLE_UPLOAD_BYTES: u64 = 100 * 1024 * 1024;
/// Largest file storage an instance admin can give one virtual server.
pub const MAX_CONFIGURABLE_FILE_STORAGE: u64 = 10 * 1024 * 1024 * 1024;
/// Largest channel file storage an instance admin can give one virtual server.
pub const MAX_CONFIGURABLE_CHANNEL_FILES: u64 = 16 * 1024 * 1024 * 1024 * 1024;
/// Largest single channel file an instance admin can allow.
pub const MAX_CONFIGURABLE_CHANNEL_FILE: u64 = 1024 * 1024 * 1024 * 1024;
/// Files and folders in one channel's file storage.
pub const MAX_FILES_PER_CHANNEL: usize = 1000;
/// Folders inside folders in a channel's file storage.
pub const MAX_FILE_FOLDER_DEPTH: usize = 8;
/// Length of a file id (hex) at the start of a download stream.
pub const FILE_ID_LEN: usize = 32;
/// Longest validity of an invite with an expiry (30 days).
pub const MAX_INVITE_LIFETIME_SECS: u64 = 30 * 24 * 3600;
pub const MAX_AWAY_MESSAGE_LEN: usize = 80;
pub const MAX_VSERVER_SLUG_LEN: usize = 32;
pub const MAX_VSERVERS: usize = 100;
pub const MAX_POKE_LEN: usize = 100;
/// Chat history kept per server or channel.
pub const MAX_HISTORY_PER_TARGET: usize = 100;
/// History entries sent when joining a server or channel.
pub const HISTORY_SEND_COUNT: usize = 50;
pub const MAX_SERVER_NAME_LEN: usize = 64;
pub const MAX_DESCRIPTION_LEN: usize = 1024;
/// Upper bounds for admin-configurable limits.
/// These caps keep the worst-case Welcome (all channels and clients with
/// maximum-length names) below MAX_FRAME_LEN; see the size test.
pub const MAX_CONFIGURABLE_CLIENTS: usize = 512;
pub const MAX_CONFIGURABLE_CONNECTIONS_PER_IP: usize = 64;
pub const MAX_CONFIGURABLE_CHANNELS: usize = 300;
/// Higher levels make joining take minutes on slow devices.
pub const MAX_CONFIGURABLE_SECURITY_LEVEL: u8 = 26;
pub const MAX_NICKNAME_LEN: usize = 32;
pub const MAX_CHANNEL_NAME_LEN: usize = 64;
pub const MAX_TOPIC_LEN: usize = 256;
/// Characters of a channel description (light markup, never HTML).
pub const MAX_CHANNEL_DESCRIPTION_LEN: usize = 4000;
/// Characters of the pattern a spacer is filled up with.
pub const MAX_SPACER_FILL_LEN: usize = 8;
pub const MAX_TEXT_LEN: usize = 4096;

pub type ClientId = u32;
pub type ChannelId = u32;
pub type GroupId = u32;
/// Chat messages in the server and channel chat and private messages.
pub type MessageId = u64;
/// Files and folders in channels' file storage.
pub type FileEntryId = u64;

/// Bit set of server-wide permissions granted by a group.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Permissions(pub u64);

impl Permissions {
    pub const NONE: Self = Self(0);
    pub const TALK: Self = Self(1 << 0);
    pub const SEND_TEXT: Self = Self(1 << 1);
    pub const CREATE_CHANNEL: Self = Self(1 << 2);
    pub const EDIT_CHANNEL: Self = Self(1 << 3);
    pub const DELETE_CHANNEL: Self = Self(1 << 4);
    pub const MOVE_CLIENTS: Self = Self(1 << 5);
    pub const KICK_CLIENTS: Self = Self(1 << 6);
    pub const ASSIGN_GROUPS: Self = Self(1 << 7);
    pub const JOIN_WITHOUT_PASSWORD: Self = Self(1 << 8);
    pub const BAN_CLIENTS: Self = Self(1 << 9);
    pub const EDIT_SERVER: Self = Self(1 << 10);
    pub const MANAGE_GROUPS: Self = Self(1 << 11);
    /// Create and revoke invites that let people past the server password.
    pub const CREATE_INVITES: Self = Self(1 << 12);
    /// Share images and files in the chat.
    pub const UPLOAD_FILES: Self = Self(1 << 13);
    /// Let people speak in channels whose talk power they don't reach.
    pub const GRANT_TALK: Self = Self(1 << 14);
    /// Give others a channel group (in channels where one has this right).
    pub const ASSIGN_CHANNEL_GROUPS: Self = Self(1 << 15);
    /// Remove other people's chat messages (own ones anyone may delete).
    pub const DELETE_MESSAGES: Self = Self(1 << 16);
    /// Create temporary channels (gone once empty) at the top level;
    /// CREATE_CHANNEL allows every kind everywhere. In a channel group: below
    /// that channel. Below other channels see [`Self::may_create_below`].
    pub const CREATE_TEMPORARY_CHANNEL: Self = Self(1 << 17);
    /// See a channel's files and download them.
    pub const BROWSE_FILES: Self = Self(1 << 18);
    /// Upload files to a channel and create folders there.
    pub const UPLOAD_CHANNEL_FILES: Self = Self(1 << 19);
    /// Rename and delete other people's files and folders (one's own
    /// uploads anyone may manage).
    pub const MANAGE_FILES: Self = Self(1 << 20);
    /// Create temporary channels below any channel.
    pub const CREATE_TEMPORARY_SUBCHANNEL: Self = Self(1 << 21);
    /// Every permission that exists today; groups only store these bits.
    pub const KNOWN: Self = Self((1 << 22) - 1);
    /// What a channel group can grant: rights that make sense in one
    /// channel (and its subchannels).
    pub const CHANNEL_SCOPED: Self = Self(
        Self::CREATE_CHANNEL.0
            | Self::EDIT_CHANNEL.0
            | Self::DELETE_CHANNEL.0
            | Self::MOVE_CLIENTS.0
            | Self::KICK_CLIENTS.0
            | Self::JOIN_WITHOUT_PASSWORD.0
            | Self::GRANT_TALK.0
            | Self::ASSIGN_CHANNEL_GROUPS.0
            | Self::DELETE_MESSAGES.0
            | Self::CREATE_TEMPORARY_CHANNEL.0
            | Self::BROWSE_FILES.0
            | Self::UPLOAD_CHANNEL_FILES.0
            | Self::MANAGE_FILES.0,
    );
    pub const ALL: Self = Self(u64::MAX);

    /// Which kinds someone may create below a channel: (temporary, every
    /// kind). `server` are their rights, `channel` those of their channel
    /// group there, `listed` whether `access.subchannels` names their group.
    /// The access list can forbid it on top of this.
    pub const fn may_create_below(server: Self, channel: Self, listed: bool) -> (bool, bool) {
        let every = server.contains(Self::CREATE_CHANNEL) || channel.contains(Self::CREATE_CHANNEL);
        let temporary = server.contains(Self::CREATE_TEMPORARY_SUBCHANNEL)
            || channel.contains(Self::CREATE_TEMPORARY_CHANNEL)
            || (listed && server.contains(Self::CREATE_TEMPORARY_CHANNEL));
        (every || temporary, every)
    }

    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    /// True if `self` grants nothing that `other` lacks. Used as a rank check:
    /// you may only act on clients whose permissions are a subset of yours.
    pub const fn is_subset_of(self, other: Self) -> bool {
        self.0 & !other.0 == 0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum CodecKind {
    /// Opus tuned for speech intelligibility.
    Voice,
    /// Opus tuned for full-band audio such as music.
    Music,
}

pub const MAX_CODEC_QUALITY: u8 = 10;

/// Audio settings of a channel; everyone talking in it encodes with these.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Codec {
    pub kind: CodecKind,
    /// 0..=MAX_CODEC_QUALITY
    pub quality: u8,
}

impl Codec {
    /// Speech at 32 kbit/s.
    pub const DEFAULT: Self = Self {
        kind: CodecKind::Voice,
        quality: 6,
    };

    /// Opus bitrate in bits per second for this setting.
    pub fn bitrate(&self) -> u32 {
        const VOICE_KBPS: [u32; 11] = [8, 12, 16, 20, 24, 28, 32, 40, 48, 56, 64];
        const MUSIC_KBPS: [u32; 11] = [24, 32, 40, 48, 64, 80, 96, 112, 128, 160, 192];
        let q = self.quality.min(MAX_CODEC_QUALITY) as usize;
        1000 * match self.kind {
            CodecKind::Voice => VOICE_KBPS[q],
            CodecKind::Music => MUSIC_KBPS[q],
        }
    }

    pub fn is_valid(&self) -> bool {
        self.quality <= MAX_CODEC_QUALITY
    }
}

impl Default for Codec {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// Built-in icons every client ships with, by name.
pub const BUILTIN_ICONS: &[&str] = &[
    "chat", "game", "music", "headset", "mic", "afk", "coffee", "star", "heart", "crown", "shield", "trophy",
    "rocket", "fire", "bolt", "code", "book", "film", "globe", "home", "team", "flag", "bell", "lock",
];

/// Largest uploaded icon. Clients scale images down before uploading.
pub const MAX_ICON_BYTES: usize = 16 * 1024;
pub const MAX_ICON_SIZE_PX: u32 = 128;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Icon {
    /// The client's standard icon for this kind of entry.
    #[default]
    Default,
    /// One of [`BUILTIN_ICONS`].
    Builtin(String),
    /// Uploaded image, identified by the hex SHA-256 of its bytes.
    Custom(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpacerAlign {
    Left,
    Center,
    Right,
    /// The text is repeated across the full width (lines like "───").
    Repeat,
}

/// A channel whose name uses TeamSpeak's spacer syntax is shown as a
/// separator line: `[spacer]`, `[lspacer]`, `[cspacer]`, `[rspacer]` or
/// `[*spacer]`, optionally followed by a number to keep names unique
/// (`[cspacer2]`), then the text. Like in TeamSpeak, spacers are ordinary
/// channels otherwise (they can be joined; a password keeps people out).
pub fn parse_spacer(name: &str) -> Option<(SpacerAlign, &str)> {
    let rest = name.strip_prefix('[')?;
    let close = rest.find(']')?;
    let tag = &rest[..close];
    let (align, suffix) = if let Some(s) = tag.strip_prefix("cspacer") {
        (SpacerAlign::Center, s)
    } else if let Some(s) = tag.strip_prefix("lspacer") {
        (SpacerAlign::Left, s)
    } else if let Some(s) = tag.strip_prefix("rspacer") {
        (SpacerAlign::Right, s)
    } else if let Some(s) = tag.strip_prefix("*spacer") {
        (SpacerAlign::Repeat, s)
    } else if let Some(s) = tag.strip_prefix("spacer") {
        (SpacerAlign::Left, s)
    } else {
        return None;
    };
    suffix.bytes().all(|b| b.is_ascii_digit()).then_some((align, &rest[close + 1..]))
}

/// True for a 64-character lowercase hex string (a custom icon id).
pub fn is_icon_id(id: &str) -> bool {
    id.len() == 64 && id.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Accepts a profile picture: PNG or JPEG (by content), at most
/// [`MAX_AVATAR_BYTES`] and [`MAX_AVATAR_SIZE_PX`] on each side.
pub fn validate_avatar(data: &[u8]) -> Result<(), &'static str> {
    if data.len() > MAX_AVATAR_BYTES {
        return Err("Profilbild ist zu groß");
    }
    if !matches!(image_mime(data), Some("image/png" | "image/jpeg")) {
        return Err("Profilbild muss PNG oder JPEG sein");
    }
    match image_dimensions(data) {
        Some((w, h)) if w > 0 && h > 0 && w <= MAX_AVATAR_SIZE_PX && h <= MAX_AVATAR_SIZE_PX => Ok(()),
        _ => Err("Profilbild darf höchstens 128×128 Pixel groß sein"),
    }
}

/// Accepts only small PNG images: correct signature, an IHDR chunk first and
/// dimensions within [`MAX_ICON_SIZE_PX`]. Everything else is rejected, in
/// particular SVG (which can carry scripts).
pub fn validate_icon_png(data: &[u8]) -> Result<(u32, u32), &'static str> {
    const SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";
    if data.len() > MAX_ICON_BYTES {
        return Err("Bild ist zu groß");
    }
    if data.len() < 33 || &data[..8] != SIGNATURE || &data[12..16] != b"IHDR" {
        return Err("Kein gültiges PNG-Bild");
    }
    let width = u32::from_be_bytes([data[16], data[17], data[18], data[19]]);
    let height = u32::from_be_bytes([data[20], data[21], data[22], data[23]]);
    if width == 0 || height == 0 || width > MAX_ICON_SIZE_PX || height > MAX_ICON_SIZE_PX {
        return Err("Bild ist zu groß (höchstens 128×128 Pixel)");
    }
    Ok((width, height))
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChannelInfo {
    pub id: ChannelId,
    pub parent: Option<ChannelId>,
    pub name: String,
    pub topic: String,
    pub has_password: bool,
    pub order: i32,
    pub codec: Codec,
    pub icon: Icon,
    /// Talk power needed to speak here (0: everyone who may talk at all).
    pub needed_talk_power: u32,
    pub access: ChannelAccess,
    pub lifetime: ChannelLifetime,
    pub style: ChannelStyle,
    /// Changes with the description, 0: there is none. The text itself is
    /// only sent on request (`GetChannelDescription`).
    pub description: u32,
}

/// How a channel looks in the tree. Everything is optional: the default is
/// the plain look.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChannelStyle {
    /// 0xRRGGBB, for the icon or a spacer's text.
    pub color: Option<u32>,
    /// Spacers: repeated left and right of the text (or all along without
    /// one); empty: nothing.
    pub fill: String,
    pub bold: bool,
    pub italic: bool,
    pub caps: bool,
}

impl ChannelStyle {
    pub fn is_valid(&self) -> bool {
        self.color.is_none_or(|c| c <= 0xff_ffff) && self.fill.chars().count() <= MAX_SPACER_FILL_LEN
    }
}

/// How long a channel exists (as in TeamSpeak).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ChannelLifetime {
    /// Stored; stays until deleted.
    #[default]
    Permanent,
    /// Not stored: gone when the server restarts.
    SemiPermanent,
    /// Deleted as soon as nobody is in it (or its subchannels).
    Temporary,
}

impl ChannelLifetime {
    /// A channel may only lie below one that lives at least as long.
    pub fn fits_below(self, parent: Self) -> bool {
        self.rank() <= parent.rank()
    }

    fn rank(self) -> u8 {
        match self {
            Self::Temporary => 0,
            Self::SemiPermanent => 1,
            Self::Permanent => 2,
        }
    }
}

/// Which groups may do what in a channel. `None` means everyone; admins
/// (and instance admins) are never restricted.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChannelAccess {
    pub join: Option<Vec<GroupId>>,
    /// Writing in the channel chat.
    pub text: Option<Vec<GroupId>>,
    /// Creating subchannels (also needs CREATE_CHANNEL).
    pub subchannels: Option<Vec<GroupId>>,
}

impl ChannelAccess {
    pub fn allows(list: &Option<Vec<GroupId>>, group: GroupId) -> bool {
        list.as_ref().is_none_or(|groups| groups.contains(&group))
    }

    pub fn is_valid(&self) -> bool {
        [&self.join, &self.text, &self.subchannels]
            .iter()
            .all(|l| l.as_ref().is_none_or(|g| g.len() <= MAX_ACCESS_GROUPS))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientInfo {
    pub id: ClientId,
    /// Stable identity (hex of the client's public key).
    pub uid: String,
    pub nickname: String,
    pub channel: ChannelId,
    pub group: GroupId,
    pub muted: bool,
    pub deafened: bool,
    /// `Some(message)` while away; the message may be empty.
    pub away: Option<String>,
    /// May speak in the current channel regardless of talk power (granted
    /// by a moderator; ends when leaving the channel).
    pub talker: bool,
    /// Asking to speak, with an optional message.
    pub talk_request: Option<String>,
    /// Short status from the profile.
    pub status: String,
    /// Profile picture: SHA-256 hex, fetched with `ClientMsg::GetAvatar`.
    pub avatar: Option<String>,
    /// Channel group in the current channel (assigned there or on a parent).
    pub channel_group: GroupId,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupInfo {
    pub id: GroupId,
    pub name: String,
    pub permissions: Permissions,
    /// Compared with a channel's `needed_talk_power`.
    #[serde(default)]
    pub talk_power: u32,
    /// Shown next to members' names instead of the group name.
    #[serde(default)]
    pub icon: Icon,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TextTarget {
    Channel,
    Server,
    Client(ClientId),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClientMsg {
    /// `version` must stay the first field: the server reads it before
    /// decoding the rest, so it can reject other versions cleanly.
    Hello {
        version: u32,
        nickname: String,
        public_key: [u8; 32],
        /// Proof of work for `public_key`, see [`security_level`].
        pow_counter: u64,
        server_password: Option<String>,
        /// Which virtual server to join ("" for the instance's default one).
        vserver: String,
        /// Invite token from an invite link; replaces the server password.
        invite: Option<String>,
        /// Optional features the client supports (appended in protocol 23;
        /// older clients are a hard cut and never reach here).
        capabilities: Capabilities,
    },
    Auth {
        signature: Vec<u8>,
    },
    JoinChannel {
        channel: ChannelId,
        password: Option<String>,
    },
    SendText {
        target: TextTarget,
        text: String,
    },
    CreateChannel {
        parent: Option<ChannelId>,
        name: String,
        topic: String,
        password: Option<String>,
        codec: Codec,
        icon: Icon,
        needed_talk_power: u32,
        access: ChannelAccess,
        lifetime: ChannelLifetime,
        style: ChannelStyle,
    },
    EditChannel {
        channel: ChannelId,
        name: Option<String>,
        topic: Option<String>,
        /// `Some(None)` removes the password.
        password: Option<Option<String>>,
        codec: Option<Codec>,
        icon: Option<Icon>,
        needed_talk_power: Option<u32>,
        access: Option<ChannelAccess>,
        lifetime: Option<ChannelLifetime>,
        style: Option<ChannelStyle>,
    },
    DeleteChannel {
        channel: ChannelId,
    },
    /// Moves a channel (with its subchannels) under `parent` (`None`: top
    /// level), right after the sibling `after` (`None`: first). Requires
    /// EDIT_CHANNEL on the channel and CREATE_CHANNEL where it goes.
    MoveChannel {
        channel: ChannelId,
        parent: Option<ChannelId>,
        after: Option<ChannelId>,
    },
    MoveClient {
        client: ClientId,
        channel: ChannelId,
    },
    KickClient {
        client: ClientId,
        reason: String,
    },
    SetClientGroup {
        client: ClientId,
        group: GroupId,
    },
    UsePrivilegeKey {
        key: String,
    },
    SetVoiceState {
        muted: bool,
        deafened: bool,
    },
    Ping {
        nonce: u64,
    },
    /// Microphone test: the server sends your voice back to you only.
    SetEchoTest {
        on: bool,
    },
    BanClient {
        client: ClientId,
        reason: String,
        /// `None` bans permanently.
        duration_secs: Option<u64>,
        /// Also ban the client's IP address (affects everyone behind it).
        ban_ip: bool,
    },
    ListBans,
    Unban {
        ban: u32,
    },
    /// Requires EDIT_SERVER; answered with `ServerMsg::ServerSettings`.
    GetServerSettings,
    SetServerSettings(ServerSettingsUpdate),
    /// PNG for use as an icon; requires EDIT_CHANNEL or EDIT_SERVER.
    /// Answered with `IconUploaded`.
    UploadIcon {
        data: Vec<u8>,
    },
    /// Answered with `IconData` (or `Error` if unknown).
    GetIcon {
        id: String,
    },
    /// Group management requires MANAGE_GROUPS; nobody can create or edit a
    /// group with permissions beyond their own.
    CreateGroup {
        name: String,
        permissions: Permissions,
        talk_power: u32,
        icon: Icon,
    },
    EditGroup {
        group: GroupId,
        name: Option<String>,
        permissions: Option<Permissions>,
        talk_power: Option<u32>,
        icon: Option<Icon>,
    },
    /// Members fall back to the default group.
    DeleteGroup {
        group: GroupId,
    },
    /// Requires ASSIGN_GROUPS and a group within the actor's own permissions.
    CreatePrivilegeKey {
        group: GroupId,
        description: String,
    },
    ListPrivilegeKeys,
    DeletePrivilegeKey {
        key: String,
    },
    /// Requires CREATE_INVITES. `lifetime_secs: None` never expires,
    /// `max_uses: None` is unlimited.
    CreateInvite {
        description: String,
        lifetime_secs: Option<u64>,
        max_uses: Option<u32>,
    },
    ListInvites,
    DeleteInvite {
        token: String,
    },
    /// Requires UPLOAD_FILES. Answered with `UploadReady`; the file then goes
    /// on a new unidirectional stream: the 8-byte token (little endian),
    /// followed by exactly `size` bytes.
    StartUpload {
        target: TextTarget,
        name: String,
        size: u64,
    },
    /// Channel group definitions; requires MANAGE_GROUPS. Permissions are
    /// limited to `Permissions::CHANNEL_SCOPED`.
    CreateChannelGroup {
        name: String,
        permissions: Permissions,
        talk_power: u32,
        icon: Icon,
    },
    EditChannelGroup {
        group: GroupId,
        name: Option<String>,
        permissions: Option<Permissions>,
        talk_power: Option<u32>,
        icon: Option<Icon>,
    },
    DeleteChannelGroup {
        group: GroupId,
    },
    /// Gives an identity a channel group in a channel (and its subchannels).
    /// Requires ASSIGN_CHANNEL_GROUPS there.
    SetChannelGroup {
        channel: ChannelId,
        uid: String,
        group: GroupId,
    },
    /// Assignments made directly on a channel; answered with `ChannelGroupMembers`.
    ListChannelGroupMembers {
        channel: ChannelId,
    },
    /// Sends someone to the default channel (KICK_CLIENTS in their channel).
    KickFromChannel {
        client: ClientId,
        reason: String,
    },
    /// Deletes a chat message: one's own always, others' with DELETE_MESSAGES
    /// (not private messages, and only of people of lower rank).
    DeleteMessage {
        id: MessageId,
    },
    /// Changes the text of one's own message.
    EditMessage {
        id: MessageId,
        text: String,
    },
    /// A channel's files (BROWSE_FILES there); answered with `ChannelFiles`.
    ListChannelFiles {
        channel: ChannelId,
    },
    /// Requires UPLOAD_CHANNEL_FILES.
    CreateFileFolder {
        channel: ChannelId,
        parent: Option<FileEntryId>,
        name: String,
    },
    /// One's own entries, or others' with MANAGE_FILES.
    RenameChannelFile {
        channel: ChannelId,
        id: FileEntryId,
        name: String,
    },
    /// One's own entries, or others' with MANAGE_FILES; folders with all
    /// they contain.
    DeleteChannelFile {
        channel: ChannelId,
        id: FileEntryId,
    },
    /// Requires UPLOAD_CHANNEL_FILES. Answered with `ChannelUploadReady`;
    /// the file then goes like a chat upload (token, then exactly `size`
    /// bytes). The server checks the content against `sha256`.
    StartChannelUpload {
        channel: ChannelId,
        folder: Option<FileEntryId>,
        name: String,
        size: u64,
        sha256: String,
    },
    /// Requires BROWSE_FILES. Sent like a chat download, named by
    /// [`channel_file_stream_id`], starting at `offset` to continue an
    /// interrupted download: the size in the header is what remains.
    DownloadChannelFile {
        channel: ChannelId,
        id: FileEntryId,
        offset: u64,
    },
    /// Everyone who has been here, newest first, filtered by name or id.
    /// Requires ASSIGN_GROUPS or BAN_CLIENTS; answered with `KnownClients`.
    ListKnownClients {
        query: String,
        offset: u32,
    },
    /// Who is in a group. Requires ASSIGN_GROUPS or MANAGE_GROUPS; answered
    /// with `GroupMembers`.
    ListGroupMembers {
        group: GroupId,
    },
    /// Puts an identity (online or not) into a group. Same rules as
    /// `SetClientGroup`: both its current and the new group must be below
    /// the actor's rank.
    SetUserGroup {
        uid: String,
        group: GroupId,
    },
    /// Ask to speak in the current channel (`None` withdraws the request).
    RequestTalk {
        message: Option<String>,
    },
    /// Requires GRANT_TALK and a lower rank than the target.
    SetTalker {
        client: ClientId,
        talker: bool,
    },
    /// The profile shown to others; sent by the client after connecting.
    SetProfile {
        status: String,
        about: String,
        /// PNG or JPEG, see [`validate_avatar`].
        avatar: Option<Vec<u8>>,
    },
    /// Answered with `ServerMsg::Profile`.
    GetProfile {
        client: ClientId,
    },
    /// Answered with `ServerMsg::AvatarData`.
    GetAvatar {
        id: String,
    },
    /// The server answers on a new unidirectional stream: the file id
    /// ([`FILE_ID_LEN`] bytes), the size (8 bytes, little endian), the content.
    Download {
        id: String,
    },
    /// `None` returns from away.
    SetAway {
        message: Option<String>,
    },
    /// Requires SEND_TEXT; rate limited like text messages.
    Poke {
        client: ClientId,
        message: String,
    },
    /// Claims instance admin rights with the instance key.
    UseInstanceKey {
        key: String,
    },
    /// Everything below requires instance admin rights.
    ListVServers,
    CreateVServer {
        slug: String,
        name: String,
        quota: VServerQuota,
    },
    UpdateVServer {
        id: u32,
        name: Option<String>,
        enabled: Option<bool>,
        quota: Option<VServerQuota>,
    },
    DeleteVServer {
        id: u32,
    },
    /// A one-time key that makes its user Admin of that virtual server.
    CreateVServerAdminKey {
        id: u32,
    },
    SetInstanceSettings(InstanceSettings),
    /// A new one-time key to add another instance admin.
    CreateInstanceKey,
    /// Revokes another admin's instance rights (not your own).
    RemoveInstanceAdmin {
        uid: String,
    },
    /// Answered with `ChannelDescription`.
    GetChannelDescription {
        channel: ChannelId,
    },
    /// Requires EDIT_CHANNEL; empty removes it.
    SetChannelDescription {
        channel: ChannelId,
        text: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryEntry {
    /// 0 only in data written before messages had ids.
    #[serde(default)]
    pub id: MessageId,
    pub from_name: String,
    pub from_uid: String,
    pub text: String,
    /// Unix milliseconds.
    pub time_ms: u64,
    #[serde(default)]
    pub attachment: Option<Attachment>,
    /// Changed by its author after sending.
    #[serde(default)]
    pub edited: bool,
    /// Removed by a moderator (their name); text and attachment are gone.
    #[serde(default)]
    pub removed_by: Option<String>,
}

/// A file or folder in a channel's file storage.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChannelFileInfo {
    pub id: FileEntryId,
    /// Folder it is in; `None` at the top.
    pub parent: Option<FileEntryId>,
    pub name: String,
    pub folder: bool,
    /// Bytes (0 for folders).
    pub size: u64,
    /// SHA-256 of the content, hex (empty for folders).
    pub sha256: String,
    pub uploader_uid: String,
    pub uploader_name: String,
    /// Unix seconds.
    pub uploaded_at: u64,
}

/// A file shared in the chat. Fetched with `ClientMsg::Download`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attachment {
    /// Random, [`FILE_ID_LEN`] hex characters.
    pub id: String,
    pub name: String,
    pub size: u64,
    /// PNG, JPEG, GIF or WebP, recognised by its content (never SVG).
    pub image: bool,
}

/// True for images the client may display inline, judged by the first bytes.
pub fn is_inline_image(head: &[u8]) -> bool {
    head.starts_with(b"\x89PNG\r\n\x1a\n")
        || head.starts_with(&[0xFF, 0xD8, 0xFF])
        || head.starts_with(b"GIF87a")
        || head.starts_with(b"GIF89a")
        || (head.len() >= 12 && &head[..4] == b"RIFF" && &head[8..12] == b"WEBP")
}

/// Largest side and pixel count of an image shown inline. Bigger ones are
/// offered as files: a few KB can declare a picture that takes gigabytes to decode.
pub const MAX_IMAGE_SIDE: u32 = 8192;
pub const MAX_IMAGE_PIXELS: u64 = 40_000_000;
/// Bytes from the start of a file that are enough to find its dimensions
/// (JPEG metadata can push the size information back).
pub const IMAGE_HEAD_LEN: usize = 256 * 1024;

/// Width and height from the image header, for PNG, GIF, JPEG and WebP.
pub fn image_dimensions(head: &[u8]) -> Option<(u32, u32)> {
    let be16 = |i: usize| head.get(i..i + 2).map(|b| u16::from_be_bytes([b[0], b[1]]) as u32);
    let le16 = |i: usize| head.get(i..i + 2).map(|b| u16::from_le_bytes([b[0], b[1]]) as u32);
    let le24 = |i: usize| head.get(i..i + 3).map(|b| u32::from_le_bytes([b[0], b[1], b[2], 0]));
    let be32 = |i: usize| head.get(i..i + 4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]));
    if head.starts_with(b"\x89PNG\r\n\x1a\n") {
        if head.get(12..16)? != b"IHDR" {
            return None;
        }
        return Some((be32(16)?, be32(20)?));
    }
    if head.starts_with(b"GIF87a") || head.starts_with(b"GIF89a") {
        return Some((le16(6)?, le16(8)?));
    }
    if head.len() >= 12 && &head[..4] == b"RIFF" && &head[8..12] == b"WEBP" {
        return match head.get(12..16)? {
            b"VP8 " => Some((le16(26)? & 0x3FFF, le16(28)? & 0x3FFF)),
            b"VP8L" => {
                let b = head.get(21..25)?;
                let bits = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
                Some(((bits & 0x3FFF) + 1, ((bits >> 14) & 0x3FFF) + 1))
            }
            b"VP8X" => Some((le24(24)? + 1, le24(27)? + 1)),
            _ => None,
        };
    }
    if head.starts_with(&[0xFF, 0xD8]) {
        let mut i = 2;
        loop {
            // Each segment: 0xFF, marker, then (except standalone markers) a length.
            while *head.get(i)? != 0xFF {
                i += 1;
            }
            while *head.get(i)? == 0xFF {
                i += 1;
            }
            let marker = *head.get(i)?;
            i += 1;
            if matches!(marker, 0xD0..=0xD9 | 0x01) {
                continue;
            }
            let len = be16(i)? as usize;
            let is_sof = matches!(marker, 0xC0..=0xCF) && !matches!(marker, 0xC4 | 0xC8 | 0xCC);
            if is_sof {
                return Some((be16(i + 5)?, be16(i + 3)?));
            }
            if len < 2 {
                return None;
            }
            i += len;
        }
    }
    None
}

/// True if the file may be shown inline: a known format whose dimensions
/// are readable and within [`MAX_IMAGE_SIDE`] / [`MAX_IMAGE_PIXELS`].
pub fn is_safe_image(head: &[u8]) -> bool {
    is_inline_image(head)
        && image_dimensions(head).is_some_and(|(w, h)| {
            w > 0 && h > 0 && w <= MAX_IMAGE_SIDE && h <= MAX_IMAGE_SIDE && w as u64 * h as u64 <= MAX_IMAGE_PIXELS
        })
}

/// MIME type of an inline image, by content.
pub fn image_mime(head: &[u8]) -> Option<&'static str> {
    if head.starts_with(b"\x89PNG") {
        Some("image/png")
    } else if head.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("image/jpeg")
    } else if head.starts_with(b"GIF8") {
        Some("image/gif")
    } else if is_inline_image(head) {
        Some("image/webp")
    } else {
        None
    }
}

/// Stream name of a channel file download: its entry id as 32 hex digits.
pub fn channel_file_stream_id(entry: FileEntryId) -> String {
    format!("{entry:032x}")
}

pub fn is_file_id(id: &str) -> bool {
    id.len() == FILE_ID_LEN && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstanceAdminInfo {
    pub uid: String,
    /// Nickname when the rights were claimed.
    pub name: String,
}

/// What the instance admin allows a virtual server and its admins.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VServerQuota {
    pub max_clients: usize,
    pub max_channels: usize,
    pub max_codec_quality: u8,
    /// VServer admins may upload their own icons.
    pub custom_icons: bool,
    /// VServer admins may set or remove the server password.
    pub server_password: bool,
    /// VServer admins may rename their server.
    pub rename: bool,
    /// Largest file that may be shared in the chat (0: no uploads).
    #[serde(default = "default_upload_bytes")]
    pub max_upload_bytes: u64,
    /// Space for shared files; the oldest are deleted beyond this.
    #[serde(default = "default_file_storage")]
    pub file_storage_bytes: u64,
    /// Space for files in channels (0: no channel files).
    #[serde(default = "default_channel_files")]
    pub channel_files_bytes: u64,
    /// Largest single file in a channel.
    #[serde(default = "default_channel_file")]
    pub max_channel_file_bytes: u64,
}

fn default_channel_files() -> u64 {
    1024 * 1024 * 1024
}

fn default_channel_file() -> u64 {
    512 * 1024 * 1024
}

fn default_upload_bytes() -> u64 {
    8 * 1024 * 1024
}

fn default_file_storage() -> u64 {
    256 * 1024 * 1024
}

impl Default for VServerQuota {
    fn default() -> Self {
        Self {
            max_clients: 64,
            max_channels: 200,
            max_codec_quality: MAX_CODEC_QUALITY,
            custom_icons: true,
            server_password: true,
            rename: true,
            max_upload_bytes: default_upload_bytes(),
            file_storage_bytes: default_file_storage(),
            channel_files_bytes: default_channel_files(),
            max_channel_file_bytes: default_channel_file(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VServerInfo {
    pub id: u32,
    /// Name in addresses: "host/<slug>"; empty for the default server.
    pub slug: String,
    pub name: String,
    pub enabled: bool,
    pub online: usize,
    pub quota: VServerQuota,
}

/// Settings for the whole instance (all virtual servers).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstanceSettings {
    /// Open connections per IPv4 address / IPv6 /64, across all virtual servers.
    pub max_connections_per_ip: usize,
}

/// Valid address names: lowercase letters, digits and dashes.
pub fn is_valid_slug(slug: &str) -> bool {
    !slug.is_empty()
        && slug.len() <= MAX_VSERVER_SLUG_LEN
        && slug.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !slug.starts_with('-')
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrivilegeKeyInfo {
    pub key: String,
    pub group: GroupId,
    pub description: String,
    pub created_by: String,
    /// Unix seconds.
    pub created_at: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupMember {
    pub uid: String,
    /// Current nickname if online, else the last one seen.
    pub nickname: String,
    pub online: bool,
}

/// Someone who has been on the server (the "client database").
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct KnownClient {
    pub uid: String,
    /// Last nickname seen.
    pub nickname: String,
    /// Unix seconds.
    pub first_seen: u64,
    /// Unix seconds (last connect or disconnect).
    pub last_seen: u64,
    pub connections: u32,
    /// Only for those who may ban.
    pub last_ip: Option<String>,
    pub group: GroupId,
    pub online: bool,
}

/// Entries per page of `KnownClients`.
pub const KNOWN_CLIENTS_PAGE: usize = 100;

/// Group members listed at most in one reply.
pub const MAX_LISTED_MEMBERS: usize = 2000;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InviteInfo {
    pub token: String,
    pub description: String,
    pub created_by: String,
    /// Unix seconds.
    pub created_at: u64,
    /// Unix seconds; `None` never expires.
    pub expires_at: Option<u64>,
    pub max_uses: Option<u32>,
    pub uses: u32,
}

/// Public server information, sent to everyone.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerInfo {
    pub name: String,
    pub description: String,
    pub max_clients: usize,
    pub has_password: bool,
    pub icon: Icon,
    /// Channels have file storage (allowed by operator, instance and admin).
    pub channel_files: bool,
}

/// Everything an admin can configure (the password itself is never sent back).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerSettings {
    pub name: String,
    pub description: String,
    pub max_clients: usize,
    pub max_channels: usize,
    pub min_security_level: u8,
    pub has_password: bool,
    pub icon: Icon,
    /// Where new clients start.
    pub default_channel: ChannelId,
    /// Server and channel chat is stored and shown to people who join later.
    pub chat_history: bool,
    /// File storage in channels (if the instance allows it at all).
    pub channel_files: bool,
    /// Limits set by the instance admin; the values above can't exceed them.
    pub quota: VServerQuota,
    /// The operator turned channel files off for the whole instance.
    pub channel_files_disabled_by_operator: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PasswordChange {
    Keep,
    Remove,
    Set(String),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerSettingsUpdate {
    pub name: String,
    pub description: String,
    pub max_clients: usize,
    pub max_channels: usize,
    pub min_security_level: u8,
    pub password: PasswordChange,
    pub icon: Icon,
    pub default_channel: ChannelId,
    pub chat_history: bool,
    pub channel_files: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BanInfo {
    pub id: u32,
    pub uid: Option<String>,
    pub ip: Option<String>,
    /// Nickname at the time of the ban.
    pub nickname: String,
    pub reason: String,
    pub banned_by: String,
    /// Unix seconds.
    pub created_at: u64,
    /// Unix seconds; `None` is permanent.
    pub expires_at: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Welcome {
    pub your_id: ClientId,
    pub server: ServerInfo,
    /// The client has instance admin rights (full rights on every virtual server).
    pub instance_admin: bool,
    pub default_channel: ChannelId,
    pub channels: Vec<ChannelInfo>,
    pub clients: Vec<ClientInfo>,
    pub groups: Vec<GroupInfo>,
    /// The server program's version, e.g. "0.15.0".
    pub server_version: String,
    /// Channel groups (TeamSpeak style): rights per channel.
    pub channel_groups: Vec<GroupInfo>,
    /// Everyone without another channel group has this one.
    pub default_channel_group: GroupId,
    /// Our own channel group assignments: (channel, group). They also apply
    /// to subchannels without an assignment of their own.
    pub my_channel_groups: Vec<(ChannelId, GroupId)>,
    /// The server's protocol number, so the client can compare numerically
    /// instead of parsing it from an error string (appended in protocol 23).
    pub server_protocol: u32,
    /// Optional features the server supports; the client uses only the
    /// intersection with its own (appended in protocol 23).
    pub capabilities: Capabilities,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChannelGroupMember {
    pub uid: String,
    pub nickname: String,
    pub online: bool,
    pub group: GroupId,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ErrorCode {
    VersionMismatch,
    AuthFailed,
    InvalidRequest,
    PermissionDenied,
    NotFound,
    WrongPassword,
    NameInUse,
    ChannelNotEmpty,
    ServerFull,
    RateLimited,
    WrongServerPassword,
    /// The identity's proof of work is below the level the server requires.
    SecurityLevelTooLow(u8),
    LimitReached,
    Banned,
    /// The invite is unknown, expired or used up.
    InvalidInvite,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum LeaveReason {
    Disconnected,
    Kicked,
    Banned,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ServerMsg {
    Challenge {
        nonce: [u8; 32],
    },
    Welcome(Welcome),
    Error {
        code: ErrorCode,
        message: String,
    },
    ChannelCreated(ChannelInfo),
    ChannelUpdated(ChannelInfo),
    ChannelDeleted {
        id: ChannelId,
    },
    ClientJoined(ClientInfo),
    ClientUpdated(ClientInfo),
    ClientLeft {
        id: ClientId,
        reason: LeaveReason,
    },
    Text {
        id: MessageId,
        from: ClientId,
        from_name: String,
        target: TextTarget,
        text: String,
        attachment: Option<Attachment>,
    },
    Kicked {
        reason: String,
    },
    Pong {
        nonce: u64,
    },
    /// Reply to `ListBans`, and after `Unban`.
    BanList(Vec<BanInfo>),
    /// Broadcast when an admin changes the server settings.
    ServerUpdated(ServerInfo),
    /// Reply to `GetServerSettings` and `SetServerSettings`.
    ServerSettings(ServerSettings),
    IconUploaded {
        id: String,
    },
    IconData {
        id: String,
        data: Vec<u8>,
    },
    GroupCreated(GroupInfo),
    GroupUpdated(GroupInfo),
    GroupDeleted {
        id: GroupId,
    },
    /// Reply to `CreatePrivilegeKey`.
    PrivilegeKeyCreated {
        key: String,
    },
    /// Reply to `ListPrivilegeKeys` and after creating/deleting a key: the
    /// keys the requester may hand out.
    PrivilegeKeys(Vec<PrivilegeKeyInfo>),
    /// Reply to `CreateInvite`.
    InviteCreated {
        token: String,
    },
    /// Reply to `ListInvites` and after creating/deleting an invite.
    Invites(Vec<InviteInfo>),
    /// Reply to `ListGroupMembers`. For the default group only the members
    /// online are listed (everyone else is in it too).
    GroupMembers {
        group: GroupId,
        members: Vec<GroupMember>,
    },
    ChannelGroupCreated(GroupInfo),
    ChannelGroupUpdated(GroupInfo),
    ChannelGroupDeleted {
        id: GroupId,
    },
    ChannelGroupMembers {
        channel: ChannelId,
        members: Vec<ChannelGroupMember>,
    },
    /// Our channel group assignments changed (all of them, as in `Welcome`).
    MyChannelGroups(Vec<(ChannelId, GroupId)>),
    /// We were sent out of a channel into the default channel.
    KickedFromChannel {
        by: String,
        reason: String,
    },
    /// A message was deleted: by its author (`removed_by: None`, it just
    /// disappears) or by a moderator (shown as removed by them).
    MessageRemoved {
        id: MessageId,
        removed_by: Option<String>,
    },
    /// Its author changed a message.
    MessageEdited {
        id: MessageId,
        text: String,
    },
    /// Reply to `ListChannelFiles`: all files and folders of the channel,
    /// and the server's storage use.
    ChannelFiles {
        channel: ChannelId,
        entries: Vec<ChannelFileInfo>,
        used: u64,
        capacity: u64,
        max_file: u64,
    },
    /// Something in a channel's files changed; ask again if it's shown.
    ChannelFilesChanged {
        channel: ChannelId,
    },
    /// Reply to `StartChannelUpload`: send the file with this token now.
    ChannelUploadReady {
        upload: u64,
    },
    /// Reply to `ListKnownClients`: one page and the number of matches.
    KnownClients {
        total: u32,
        offset: u32,
        entries: Vec<KnownClient>,
    },
    /// Reply to `GetProfile`.
    Profile {
        client: ClientId,
        about: String,
        /// Seconds since the client connected.
        connected_secs: u64,
    },
    AvatarData {
        id: String,
        data: Vec<u8>,
    },
    /// Reply to `StartUpload`: send the file with this token now.
    UploadReady {
        upload: u64,
    },
    Poked {
        from: ClientId,
        from_name: String,
        message: String,
    },
    /// The default channel changed (new clients start there).
    DefaultChannelChanged {
        channel: ChannelId,
    },
    /// Sent after redeeming the instance key.
    InstanceAdmin(bool),
    /// Reply to instance requests: all virtual servers and instance settings.
    VServerList {
        vservers: Vec<VServerInfo>,
        settings: InstanceSettings,
        admins: Vec<InstanceAdminInfo>,
    },
    /// Reply to `CreateInstanceKey`.
    InstanceKey {
        key: String,
    },
    /// Earlier messages, oldest first: the server chat after connecting, a
    /// channel's chat after joining it. `channel: None` is the server chat.
    History {
        channel: Option<ChannelId>,
        entries: Vec<HistoryEntry>,
    },
    VServerAdminKey {
        id: u32,
        key: String,
    },
    ChannelDescription {
        channel: ChannelId,
        /// `ChannelInfo::description` this text belongs to.
        mark: u32,
        text: String,
    },
}

/// Security level of an identity: leading zero bits of
/// SHA-256("voicechat-pow-v1" | public key | counter). Raising it costs the
/// client about 2^level hashes once, which makes mass-creating identities
/// expensive (same idea as TeamSpeak's identity security level).
pub fn security_level(public_key: &[u8; 32], counter: u64) -> u8 {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(b"voicechat-pow-v1");
    h.update(public_key);
    h.update(counter.to_le_bytes());
    let digest = h.finalize();
    let mut bits = 0u8;
    for byte in digest {
        if byte == 0 {
            bits += 8;
        } else {
            bits += byte.leading_zeros() as u8;
            break;
        }
    }
    bits
}

/// Searches counters from `start` until the level is reached.
pub fn find_pow_counter(public_key: &[u8; 32], start: u64, level: u8) -> u64 {
    (start..)
        .find(|&c| security_level(public_key, c) >= level)
        .expect("level is reachable")
}

/// TLS exporter label (RFC 5705/8446) for the authentication channel binding.
pub const AUTH_EXPORTER_LABEL: &[u8] = b"EXPORTER-voicechat-auth";

/// The bytes a client signs with its identity key to answer a challenge.
///
/// `channel_binding` is keying material exported from this very TLS session
/// (both sides derive the same value with [`AUTH_EXPORTER_LABEL`]). A server
/// that relays the challenge to another server has a different TLS session
/// there, so a relayed signature does not verify.
pub fn auth_message(nonce: &[u8; 32], channel_binding: &[u8; 32]) -> Vec<u8> {
    let mut msg = b"voicechat-auth-v2".to_vec();
    msg.extend_from_slice(channel_binding);
    msg.extend_from_slice(nonce);
    msg
}

#[derive(Debug, thiserror::Error)]
pub enum FrameError {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("frame too large: {0} bytes")]
    TooLarge(usize),
    #[error("decode: {0}")]
    Codec(#[from] postcard::Error),
}

pub async fn write_frame<W, T>(w: &mut W, msg: &T) -> Result<(), FrameError>
where
    W: AsyncWrite + Unpin,
    T: Serialize,
{
    let body = postcard::to_stdvec(msg)?;
    if body.len() > MAX_FRAME_LEN {
        return Err(FrameError::TooLarge(body.len()));
    }
    let mut buf = Vec::with_capacity(4 + body.len());
    buf.extend_from_slice(&(body.len() as u32).to_be_bytes());
    buf.extend_from_slice(&body);
    w.write_all(&buf).await?;
    Ok(())
}

pub async fn read_frame<R, T>(r: &mut R) -> Result<T, FrameError>
where
    R: AsyncRead + Unpin,
    T: DeserializeOwned,
{
    let body = read_frame_bytes(r, MAX_FRAME_LEN).await?;
    Ok(postcard::from_bytes(&body)?)
}

/// Reads one raw frame, rejecting it before allocating if it exceeds `max`.
pub async fn read_frame_bytes<R>(r: &mut R, max: usize) -> Result<Vec<u8>, FrameError>
where
    R: AsyncRead + Unpin,
{
    let len = r.read_u32().await? as usize;
    if len > max {
        return Err(FrameError::TooLarge(len));
    }
    let mut body = vec![0; len];
    r.read_exact(&mut body).await?;
    Ok(body)
}

pub fn decode<T: DeserializeOwned>(body: &[u8]) -> Result<T, FrameError> {
    Ok(postcard::from_bytes(body)?)
}

/// Protocol version of an encoded `Hello`, readable even if the rest of the
/// message has a layout from another version. Relies on postcard encoding the
/// enum variant index and then `version` as the first two varints.
pub fn hello_version(body: &[u8]) -> Option<u32> {
    let (variant, rest): (u32, &[u8]) = postcard::take_from_bytes(body).ok()?;
    if variant != 0 {
        return None;
    }
    postcard::take_from_bytes::<u32>(rest).ok().map(|(v, _)| v)
}

/// Flag bit: last packet of a transmission (push-to-talk released / silence).
pub const VOICE_FLAG_END: u8 = 1;

/// A voice packet as received by a client.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VoicePacket {
    pub from: ClientId,
    pub seq: u16,
    pub flags: u8,
    /// One Opus frame.
    pub payload: Bytes,
}

/// Client -> server datagram: `seq:u16 | flags:u8 | opus`.
pub fn encode_client_voice(seq: u16, flags: u8, opus: &[u8]) -> Bytes {
    let mut b = BytesMut::with_capacity(3 + opus.len());
    b.put_u16(seq);
    b.put_u8(flags);
    b.put_slice(opus);
    b.freeze()
}

pub fn decode_client_voice(data: &Bytes) -> Option<(u16, u8, Bytes)> {
    if data.len() < 3 {
        return None;
    }
    let seq = u16::from_be_bytes([data[0], data[1]]);
    Some((seq, data[2], data.slice(3..)))
}

/// Server -> client datagram: `from:u32 | seq:u16 | flags:u8 | opus`.
pub fn encode_server_voice(from: ClientId, seq: u16, flags: u8, opus: &[u8]) -> Bytes {
    let mut b = BytesMut::with_capacity(7 + opus.len());
    b.put_u32(from);
    b.put_u16(seq);
    b.put_u8(flags);
    b.put_slice(opus);
    b.freeze()
}

pub fn decode_server_voice(data: &Bytes) -> Option<VoicePacket> {
    if data.len() < 7 {
        return None;
    }
    Some(VoicePacket {
        from: u32::from_be_bytes([data[0], data[1], data[2], data[3]]),
        seq: u16::from_be_bytes([data[4], data[5]]),
        flags: data[6],
        payload: data.slice(7..),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn frame_roundtrip() {
        let msg = ClientMsg::SendText {
            target: TextTarget::Client(7),
            text: "hallo".into(),
        };
        let mut buf = Vec::new();
        write_frame(&mut buf, &msg).await.unwrap();
        let back: ClientMsg = read_frame(&mut buf.as_slice()).await.unwrap();
        assert_eq!(back, msg);
    }

    #[test]
    fn voice_roundtrip() {
        let c = encode_client_voice(513, VOICE_FLAG_END, b"opus");
        assert_eq!(
            decode_client_voice(&c),
            Some((513, VOICE_FLAG_END, Bytes::from_static(b"opus")))
        );
        let s = encode_server_voice(42, 9, 0, b"xy");
        let p = decode_server_voice(&s).unwrap();
        assert_eq!((p.from, p.seq, p.flags, &p.payload[..]), (42, 9, 0, &b"xy"[..]));
    }

    #[test]
    fn hello_version_is_readable_across_layouts() {
        let hello = ClientMsg::Hello {
            version: PROTOCOL_VERSION,
            nickname: "x".into(),
            public_key: [7; 32],
            pow_counter: 3,
            server_password: None,
            vserver: String::new(),
            invite: None,
            capabilities: Capabilities::ALL,
        };
        assert_eq!(hello_version(&postcard::to_stdvec(&hello).unwrap()), Some(PROTOCOL_VERSION));
        // A version-1 Hello had only (version, nickname, public_key).
        #[derive(Serialize)]
        enum OldMsg {
            Hello { version: u32, nickname: String, public_key: [u8; 32] },
        }
        let old = OldMsg::Hello { version: 1, nickname: "x".into(), public_key: [7; 32] };
        assert_eq!(hello_version(&postcard::to_stdvec(&old).unwrap()), Some(1));
        let ping = ClientMsg::Ping { nonce: 1 };
        assert_eq!(hello_version(&postcard::to_stdvec(&ping).unwrap()), None);
    }

    #[test]
    fn variant_index_spots_a_future_message() {
        // A known message's index is below the count we maintain, and it decodes.
        let known = postcard::to_stdvec(&ClientMsg::Auth { signature: vec![1, 2] }).unwrap();
        assert!(variant_index(&known).unwrap() < CLIENT_MSG_VARIANTS);
        assert!(decode::<ClientMsg>(&known).is_ok());
        // A newer peer sends a variant one past the end of our enum. postcard
        // writes the discriminant as a leading varint (68 fits in one byte), so
        // we can forge such a frame: the index says "future", and decoding it
        // as a ClientMsg fails — which is exactly how the loop tells a message
        // to skip from one that is corrupt.
        assert!(CLIENT_MSG_VARIANTS < 128);
        let future = vec![CLIENT_MSG_VARIANTS as u8, 0, 0, 0];
        assert_eq!(variant_index(&future), Some(CLIENT_MSG_VARIANTS));
        assert!(variant_index(&future).unwrap() >= CLIENT_MSG_VARIANTS);
        assert!(decode::<ClientMsg>(&future).is_err());
    }

    #[test]
    fn capabilities_intersect_to_the_common_set() {
        let a = Capabilities(0b1011);
        let b = Capabilities(0b0110);
        assert_eq!(a.intersect(b), Capabilities(0b0010));
        assert!(a.contains(Capabilities(0b0001)));
        assert!(!a.contains(Capabilities(0b0100)));
        // An unknown future bit in the peer's set is simply not in the common set.
        assert_eq!(Capabilities(0b0001).intersect(Capabilities(1 << 40)), Capabilities::NONE);
    }

    #[test]
    fn an_old_reader_ignores_an_appended_handshake_field() {
        // postcard ignores trailing bytes: a reader that predates an appended
        // field still decodes the message and just misses the new field. This
        // is what lets Hello/Welcome grow without breaking older 23+ peers.
        #[derive(Serialize)]
        struct NewWelcomeTail {
            your_id: ClientId,
            extra_future_field: u64,
        }
        #[derive(Deserialize)]
        struct OldWelcomeHead {
            your_id: ClientId,
        }
        let bytes = postcard::to_stdvec(&NewWelcomeTail { your_id: 7, extra_future_field: 99 }).unwrap();
        let head: OldWelcomeHead = postcard::from_bytes(&bytes).unwrap();
        assert_eq!(head.your_id, 7);
    }

    #[test]
    fn proof_of_work_reaches_level() {
        let key = [42u8; 32];
        let c = find_pow_counter(&key, 0, 10);
        assert!(security_level(&key, c) >= 10);
    }

    #[test]
    fn codec_bitrates_cover_all_qualities() {
        for q in 0..=MAX_CODEC_QUALITY {
            for kind in [CodecKind::Voice, CodecKind::Music] {
                let b = Codec { kind, quality: q }.bitrate();
                assert!((8_000..=192_000).contains(&b));
            }
        }
        assert_eq!(Codec::DEFAULT.bitrate(), 32_000);
        assert!(!Codec { kind: CodecKind::Voice, quality: 11 }.is_valid());
    }

    #[test]
    fn icon_validation_accepts_small_png_only() {
        let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
        png.extend_from_slice(&64u32.to_be_bytes());
        png.extend_from_slice(&64u32.to_be_bytes());
        png.extend_from_slice(&[8, 6, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(validate_icon_png(&png), Ok((64, 64)));

        let mut huge = png.clone();
        huge[16..20].copy_from_slice(&4096u32.to_be_bytes());
        assert!(validate_icon_png(&huge).is_err());
        assert!(validate_icon_png(b"<svg onload=alert(1)>").is_err());
        assert!(validate_icon_png(&[0xFF, 0xD8, 0xFF, 0xE0]).is_err(), "JPEG must be converted by the client");
        let mut big = png.clone();
        big.resize(MAX_ICON_BYTES + 1, 0);
        assert!(validate_icon_png(&big).is_err());
    }

    #[test]
    fn icon_ids_are_strict_hex() {
        assert!(is_icon_id(&"a1".repeat(32)));
        assert!(!is_icon_id(&"A1".repeat(32)));
        assert!(!is_icon_id("../../etc/passwd"));
        assert!(!is_icon_id(&"a".repeat(63)));
    }

    #[test]
    fn worst_case_snapshots_fit_in_a_frame() {
        let wide = |n: usize| "😀".repeat(n); // 4 bytes per char
        let channel = |id| ChannelInfo {
            id,
            parent: Some(id),
            name: wide(MAX_CHANNEL_NAME_LEN),
            topic: wide(MAX_TOPIC_LEN),
            has_password: true,
            order: i32::MAX,
            codec: Codec::DEFAULT,
            icon: Icon::Custom("a".repeat(64)),
            needed_talk_power: u32::MAX,
            lifetime: ChannelLifetime::Temporary,
            style: ChannelStyle {
                color: Some(u32::MAX),
                fill: wide(MAX_SPACER_FILL_LEN),
                bold: true,
                italic: true,
                caps: true,
            },
            description: u32::MAX,
            access: ChannelAccess {
                join: Some(vec![u32::MAX; MAX_ACCESS_GROUPS]),
                text: Some(vec![u32::MAX; MAX_ACCESS_GROUPS]),
                subchannels: Some(vec![u32::MAX; MAX_ACCESS_GROUPS]),
            },
        };
        let client = |id| ClientInfo {
            id,
            uid: "a".repeat(64),
            nickname: wide(MAX_NICKNAME_LEN),
            channel: u32::MAX,
            group: u32::MAX,
            muted: true,
            deafened: true,
            away: Some(wide(MAX_AWAY_MESSAGE_LEN)),
            talker: true,
            talk_request: Some(wide(MAX_TALK_REQUEST_LEN)),
            status: wide(MAX_STATUS_LEN),
            avatar: Some("a".repeat(64)),
            channel_group: u32::MAX,
        };
        let welcome = ServerMsg::Welcome(Welcome {
            server_version: "0.0.0".into(),
            channel_groups: (0..16)
                .map(|id| GroupInfo {
                    id,
                    name: wide(MAX_GROUP_NAME_LEN),
                    permissions: Permissions::ALL,
                    talk_power: u32::MAX,
                    icon: Icon::Custom("a".repeat(64)),
                })
                .collect(),
            default_channel_group: 3,
            my_channel_groups: (0..MAX_CONFIGURABLE_CHANNELS as u32).map(|c| (c, u32::MAX)).collect(),
            server_protocol: PROTOCOL_VERSION,
            capabilities: Capabilities::ALL,
            your_id: 1,
            instance_admin: true,
            server: ServerInfo {
                name: wide(MAX_SERVER_NAME_LEN),
                description: wide(MAX_DESCRIPTION_LEN),
                max_clients: MAX_CONFIGURABLE_CLIENTS,
                has_password: true,
                icon: Icon::Custom("a".repeat(64)),
                channel_files: true,
            },
            default_channel: 1,
            channels: (0..MAX_CONFIGURABLE_CHANNELS as u32).map(channel).collect(),
            clients: (0..MAX_CONFIGURABLE_CLIENTS as u32).map(client).collect(),
            groups: (0..16)
                .map(|id| GroupInfo {
                    id,
                    name: wide(MAX_CHANNEL_NAME_LEN),
                    permissions: Permissions::ALL,
                    talk_power: u32::MAX,
                    icon: Icon::Custom("a".repeat(64)),
                })
                .collect(),
        });
        let size = postcard::to_stdvec(&welcome).unwrap().len();
        assert!(size < MAX_FRAME_LEN * 9 / 10, "welcome is {size} bytes");

        // 500 bans (server cap) with maximum-length fields.
        let ban = |id| BanInfo {
            id,
            uid: Some("a".repeat(64)),
            ip: Some("ffff:ffff:ffff:ffff::/64".into()),
            nickname: wide(MAX_NICKNAME_LEN),
            reason: wide(MAX_TOPIC_LEN),
            banned_by: wide(MAX_NICKNAME_LEN),
            created_at: u64::MAX,
            expires_at: Some(u64::MAX),
        };
        let bans = ServerMsg::BanList((0..500).map(ban).collect());
        let size = postcard::to_stdvec(&bans).unwrap().len();
        assert!(size < MAX_FRAME_LEN * 9 / 10, "ban list is {size} bytes");
    }

    #[test]
    fn spacer_names_are_recognized() {
        assert_eq!(parse_spacer("[cspacer]Gaming"), Some((SpacerAlign::Center, "Gaming")));
        assert_eq!(parse_spacer("[*spacer3]─"), Some((SpacerAlign::Repeat, "─")));
        assert_eq!(parse_spacer("[rspacer12]Ende"), Some((SpacerAlign::Right, "Ende")));
        assert_eq!(parse_spacer("[spacer]"), Some((SpacerAlign::Left, "")));
        assert_eq!(parse_spacer("[cspacerX]x"), None, "only digits may follow the tag");
        assert_eq!(parse_spacer("Lobby"), None);
        assert_eq!(parse_spacer("[AFK] Lounge"), None);
    }

    #[test]
    fn full_channel_file_list_fits_in_a_frame() {
        let entry = |id| ChannelFileInfo {
            id,
            parent: Some(u64::MAX),
            name: "😀".repeat(MAX_FILE_NAME_LEN),
            folder: false,
            size: u64::MAX,
            sha256: "a".repeat(64),
            uploader_uid: "a".repeat(64),
            uploader_name: "😀".repeat(MAX_NICKNAME_LEN),
            uploaded_at: u64::MAX,
        };
        let msg = ServerMsg::ChannelFiles {
            channel: u32::MAX,
            entries: (0..MAX_FILES_PER_CHANNEL as u64).map(entry).collect(),
            used: u64::MAX,
            capacity: u64::MAX,
            max_file: u64::MAX,
        };
        assert!(postcard::to_allocvec(&msg).unwrap().len() <= MAX_FRAME_LEN);
    }

    #[test]
    fn history_batch_fits_in_a_frame() {
        let entry = HistoryEntry {
            id: u64::MAX,
            edited: true,
            removed_by: Some("😀".repeat(MAX_NICKNAME_LEN)),
            from_name: "😀".repeat(MAX_NICKNAME_LEN),
            from_uid: "a".repeat(64),
            text: "😀".repeat(MAX_TEXT_LEN),
            time_ms: u64::MAX,
            attachment: Some(Attachment {
                id: "0".repeat(FILE_ID_LEN),
                name: "😀".repeat(MAX_FILE_NAME_LEN),
                size: u64::MAX,
                image: true,
            }),
        };
        let msg = ServerMsg::History {
            channel: Some(1),
            entries: vec![entry; HISTORY_SEND_COUNT],
        };
        let size = postcard::to_stdvec(&msg).unwrap().len();
        assert!(size < MAX_FRAME_LEN, "{size}");
    }

    #[test]
    fn images_are_recognised_by_content() {
        assert!(is_inline_image(b"\x89PNG\r\n\x1a\n...."));
        assert!(is_inline_image(&[0xFF, 0xD8, 0xFF, 0xE0]));
        assert!(is_inline_image(b"GIF89a.."));
        assert!(is_inline_image(b"RIFF\0\0\0\0WEBPVP8 "));
        assert!(!is_inline_image(b"<svg xmlns=\"http://www.w3.org/2000/svg\">"));
        assert!(!is_inline_image(b"RIFF\0\0\0\0WAVE"));
        assert_eq!(image_mime(b"GIF87a"), Some("image/gif"));

        let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
        png.extend_from_slice(&640u32.to_be_bytes());
        png.extend_from_slice(&480u32.to_be_bytes());
        assert_eq!(image_dimensions(&png), Some((640, 480)));
        assert!(is_safe_image(&png));
        // A tiny file declaring a gigantic picture is not shown inline.
        let mut bomb = png[..16].to_vec();
        bomb.extend_from_slice(&30_000u32.to_be_bytes());
        bomb.extend_from_slice(&30_000u32.to_be_bytes());
        assert!(!is_safe_image(&bomb));
        let gif = b"GIF89a\x40\x01\xf0\x00";
        assert_eq!(image_dimensions(gif), Some((320, 240)));
        // JPEG: APP0 segment, then SOF0 with height 100, width 200.
        let jpeg = [
            0xFF, 0xD8, 0xFF, 0xE0, 0, 4, 0, 0, 0xFF, 0xC0, 0, 11, 8, 0, 100, 0, 200, 1, 1, 0x11, 0,
        ];
        assert_eq!(image_dimensions(&jpeg), Some((200, 100)));
        assert_eq!(image_dimensions(&[0xFF, 0xD8, 0xFF, 0xE0, 0, 1]), None);
        assert_eq!(image_mime(b"%PDF-1.7"), None);
    }

    #[test]
    fn slugs_are_strict() {
        for ok in ["gaming", "clan-42", "a"] {
            assert!(is_valid_slug(ok), "{ok}");
        }
        for bad in ["", "Gaming", "a/b", "-x", "ü", &"a".repeat(33), "a b"] {
            assert!(!is_valid_slug(bad), "{bad}");
        }
    }

    #[test]
    fn permission_ranks() {
        let normal = Permissions::TALK.union(Permissions::SEND_TEXT);
        assert!(normal.is_subset_of(Permissions::ALL));
        assert!(!Permissions::ALL.is_subset_of(normal));
        assert!(Permissions::ALL.contains(Permissions::KICK_CLIENTS));
    }
}
