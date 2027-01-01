// Types mirror the Rust side (serde JSON) and thin wrappers around Tauri commands.
import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

/** On Windows the page handles dragging itself, or nothing could be dragged inside it. */
export const PAGE_HANDLES_DROPS = navigator.userAgent.includes("Windows");
/** No server accepts larger files in the chat. */
export const MAX_SHARED_FILE = 100 * 1024 * 1024;

export type TextTarget = "Channel" | "Server" | { Client: number };

export type Icon = "Default" | { Builtin: string } | { Custom: string };

export type CodecKind = "Voice" | "Music";

export interface Codec {
  kind: CodecKind;
  /** 0..=10 */
  quality: number;
}

export const DEFAULT_CODEC: Codec = { kind: "Voice", quality: 6 };

/** Same table as the Rust `Codec::bitrate`, in kbit/s. */
export function codecKbps(c: Codec): number {
  const voice = [8, 12, 16, 20, 24, 28, 32, 40, 48, 56, 64];
  const music = [24, 32, 40, 48, 64, 80, 96, 112, 128, 160, 192];
  return (c.kind === "Music" ? music : voice)[Math.max(0, Math.min(10, c.quality))];
}

export function codecLabel(c: Codec): string {
  return `${c.kind === "Music" ? "Musik" : "Sprache"}, Stufe ${c.quality} (${codecKbps(c)} kbit/s)`;
}

export type SpacerAlign = "left" | "center" | "right" | "repeat";

/** Favorites grouped by folder: top level first, then folders in the
 * order they first appear. Keeps each bookmark's index in the list. */
export function bookmarkFolders(
  list: Bookmark[],
  order: string[] = [],
): { folder: string | null; items: { b: Bookmark; i: number }[] }[] {
  const groups = new Map<string | null, { b: Bookmark; i: number }[]>();
  groups.set(null, []);
  for (const f of order) groups.set(f, []);
  list.forEach((b, i) => {
    const folder = b.folder?.trim() || null;
    if (!groups.has(folder)) groups.set(folder, []);
    groups.get(folder)!.push({ b, i });
  });
  return [...groups.entries()]
    .filter(([folder, items]) => folder === null || items.length > 0)
    .map(([folder, items]) => ({ folder, items }));
}

/** A channel's name as people should read it: spacers without their
 * "[cspacer]" tag (a line spacer as "Trennlinie"). */
export function channelLabel(name: string): string {
  const spacer = parseSpacer(name);
  if (!spacer) return name;
  if (spacer.align === "repeat") return "Trennlinie";
  return spacer.text.trim() || "Trenner";
}

/** Same rules as `parse_spacer` in the protocol crate (TeamSpeak syntax). */
export function parseSpacer(name: string): { align: SpacerAlign; text: string } | null {
  const m = /^\[(c|l|r|\*)?spacer(\d*)\](.*)$/.exec(name);
  if (!m) return null;
  const align: SpacerAlign = m[1] === "c" ? "center" : m[1] === "r" ? "right" : m[1] === "*" ? "repeat" : "left";
  return { align, text: m[3] };
}

/** Builds a spacer name, numbered so it doesn't clash with its siblings. */
export function spacerName(align: SpacerAlign, text: string, siblings: string[]): string {
  const tag = { left: "l", center: "c", right: "r", repeat: "*" }[align];
  for (let n = 0; ; n++) {
    const name = `[${tag}spacer${n || ""}]${text}`;
    if (!siblings.some((s) => s.toLowerCase() === name.toLowerCase())) return name;
  }
}

export interface ChannelInfo {
  id: number;
  parent: number | null;
  name: string;
  topic: string;
  has_password: boolean;
  order: number;
  codec: Codec;
  icon: Icon;
  /** Talk power needed to speak here; 0 = everyone who may talk. */
  needed_talk_power: number;
  access: ChannelAccess;
  lifetime: ChannelLifetime;
  style: ChannelStyle;
  /** Changes with the description (fetched on request); 0: there is none. */
  description: number;
}

/** How a channel looks; the default is the plain look. */
export interface ChannelStyle {
  /** 0xRRGGBB, for the icon or a spacer's text. */
  color: number | null;
  /** Spacers: repeated beside the text; empty: nothing. */
  fill: string;
  bold: boolean;
  italic: boolean;
  caps: boolean;
}

export const PLAIN_STYLE: ChannelStyle = { color: null, fill: "", bold: false, italic: false, caps: false };
export const MAX_SPACER_FILL = 8;

export const cssColor = (color: number | null): string | undefined =>
  color === null ? undefined : `#${color.toString(16).padStart(6, "0")}`;

/** Stored for good, gone at the next server restart, or gone once empty. */
export type ChannelLifetime = "Permanent" | "SemiPermanent" | "Temporary";

/** Group ids per action; null = everyone. Admins are never restricted. */
export interface ChannelAccess {
  join: number[] | null;
  text: number[] | null;
  subchannels: number[] | null;
}

/** `needed_talk_power` of a channel where nobody can talk, admins included. */
export const SILENT_CHANNEL = 4294967295;

export const OPEN_ACCESS: ChannelAccess = { join: null, text: null, subchannels: null };

export interface Profile {
  status: string;
  about: string;
  /** PNG or JPEG, base64. */
  avatar: string | null;
}

export interface ClientInfo {
  id: number;
  uid: string;
  nickname: string;
  channel: number;
  group: number;
  muted: boolean;
  deafened: boolean;
  /** Away message while away (may be empty), null when present. */
  away: string | null;
  /** May speak here regardless of talk power (granted by a moderator). */
  talker: boolean;
  /** Asking to speak (message may be empty). */
  talk_request: string | null;
  status: string;
  /** Profile picture id (SHA-256), fetched with requestAvatar. */
  avatar: string | null;
  /** Channel group in the current channel. */
  channel_group: number;
}

export interface Perms {
  talk: boolean;
  send_text: boolean;
  create_channel: boolean;
  edit_channel: boolean;
  delete_channel: boolean;
  move_clients: boolean;
  kick_clients: boolean;
  ban_clients: boolean;
  assign_groups: boolean;
  join_without_password: boolean;
  edit_server: boolean;
  manage_groups: boolean;
  create_invites: boolean;
  upload_files: boolean;
  grant_talk: boolean;
  assign_channel_groups: boolean;
  delete_messages: boolean;
  create_temporary_channel: boolean;
  browse_files: boolean;
  upload_channel_files: boolean;
  manage_files: boolean;
}

export interface GroupView {
  id: number;
  name: string;
  permissions: string[];
  /** Strictly below our own rights: may be renamed, changed or deleted. */
  editable: boolean;
  /** Within our own rights: may be assigned or get keys. */
  assignable: boolean;
  talk_power: number;
  /** All rights (Admin): never restricted by channel rules. */
  full: boolean;
  /** Shown next to members' names; "Default" shows the group name instead. */
  icon: Icon;
}

/** Same bits as `Permissions` in the protocol crate. */
export const PERMISSIONS: { name: string; bit: number; label: string; description: string }[] = [
  { name: "talk", bit: 1 << 0, label: "Sprechen", description: "Darf im Kanal sprechen" },
  { name: "send_text", bit: 1 << 1, label: "Schreiben", description: "Darf Chat-Nachrichten senden" },
  { name: "create_channel", bit: 1 << 2, label: "Kanäle erstellen", description: "" },
  { name: "edit_channel", bit: 1 << 3, label: "Kanäle bearbeiten", description: "Name, Thema, Passwort, Codec, Icon" },
  { name: "delete_channel", bit: 1 << 4, label: "Kanäle löschen", description: "" },
  { name: "move_clients", bit: 1 << 5, label: "Nutzer verschieben", description: "Nur Nutzer mit niedrigerem Rang" },
  { name: "kick_clients", bit: 1 << 6, label: "Nutzer kicken", description: "Nur Nutzer mit niedrigerem Rang" },
  { name: "ban_clients", bit: 1 << 9, label: "Nutzer bannen", description: "Nur Nutzer mit niedrigerem Rang" },
  { name: "join_without_password", bit: 1 << 8, label: "Kanäle ohne Passwort betreten", description: "" },
  { name: "assign_groups", bit: 1 << 7, label: "Gruppen zuweisen", description: "Auch Berechtigungsschlüssel erzeugen" },
  { name: "manage_groups", bit: 1 << 11, label: "Gruppen verwalten", description: "Gruppen anlegen, ändern, löschen" },
  { name: "create_invites", bit: 1 << 12, label: "Einladungen erstellen", description: "Einladungslinks, die am Server-Passwort vorbei führen" },
  { name: "assign_channel_groups", bit: 1 << 15, label: "Kanalgruppen vergeben", description: "Anderen in einem Kanal z. B. Operator oder Kanal-Admin geben" },
  { name: "grant_talk", bit: 1 << 14, label: "Sprecherlaubnis erteilen", description: "Auch wer zu wenig Sprechkraft hat, darf dann im Kanal sprechen" },
  { name: "create_temporary_channel", bit: 1 << 17, label: "Temporäre Kanäle erstellen", description: "Ganz oben im Kanalbaum; sie verschwinden, sobald niemand mehr drin ist" },
  { name: "create_temporary_subchannel", bit: 1 << 21, label: "Temporäre Unterkanäle erstellen", description: "In jedem Kanal. Ohne dieses Recht nur im eigenen Kanal und dort, wo die Gruppe bei „Unterkanäle anlegen“ ausgewählt ist" },
  { name: "browse_files", bit: 1 << 18, label: "Dateien sehen und herunterladen", description: "Die Dateiablage der Kanäle" },
  { name: "upload_channel_files", bit: 1 << 19, label: "Dateien hochladen", description: "In die Dateiablage der Kanäle, auch Ordner anlegen" },
  { name: "manage_files", bit: 1 << 20, label: "Fremde Dateien verwalten", description: "Dateien anderer umbenennen und löschen (eigene darf jeder)" },
  { name: "delete_messages", bit: 1 << 16, label: "Fremde Nachrichten löschen", description: "Nachrichten von Nutzern mit niedrigerem Rang entfernen (eigene darf jeder löschen)" },
  { name: "upload_files", bit: 1 << 13, label: "Dateien teilen", description: "Bilder und Dateien im Chat senden" },
  { name: "edit_server", bit: 1 << 10, label: "Server bearbeiten", description: "Name, Passwort, Limits, Icon" },
];

export function permissionBits(names: string[]): number {
  return PERMISSIONS.filter((p) => names.includes(p.name)).reduce((bits, p) => bits | p.bit, 0);
}

/** Rights a channel group can give (same as `Permissions::CHANNEL_SCOPED`). */
export const CHANNEL_SCOPED = [
  "create_channel",
  "edit_channel",
  "delete_channel",
  "move_clients",
  "kick_clients",
  "join_without_password",
  "grant_talk",
  "assign_channel_groups",
  "delete_messages",
  "create_temporary_channel",
  "browse_files",
  "upload_channel_files",
  "manage_files",
];

/** Our rights in a channel (falls back to the server-wide ones). */
export function permsIn(snap: Snapshot, channel: number | undefined): Perms {
  return (channel !== undefined && snap.channel_perms?.[channel]) || snap.perms;
}

export interface ChannelGroupMember {
  uid: string;
  nickname: string;
  online: boolean;
  group: number;
}

export interface KnownClient {
  uid: string;
  nickname: string;
  first_seen: number;
  last_seen: number;
  connections: number;
  /** Only for people who may ban. */
  last_ip: string | null;
  group: number;
  online: boolean;
}

export interface GroupMember {
  uid: string;
  nickname: string;
  online: boolean;
}

export interface PrivilegeKeyInfo {
  key: string;
  group: number;
  description: string;
  created_by: string;
  created_at: number;
}

export interface InviteInfo {
  token: string;
  description: string;
  created_by: string;
  created_at: number;
  expires_at: number | null;
  max_uses: number | null;
  uses: number;
}

/** Parts of a `foxwave://` invite link. */
export interface InviteLink {
  address: string;
  fingerprint: string | null;
  invite: string | null;
}

/** Everything an admin can configure; the password itself is never sent back. */
export interface VServerQuota {
  max_clients: number;
  max_channels: number;
  max_codec_quality: number;
  custom_icons: boolean;
  server_password: boolean;
  rename: boolean;
  max_upload_bytes: number;
  file_storage_bytes: number;
  /** Space for files in channels; 0 = none. */
  channel_files_bytes: number;
  max_channel_file_bytes: number;
}

export interface VServerInfo {
  id: number;
  slug: string;
  name: string;
  enabled: boolean;
  online: number;
  quota: VServerQuota;
}

export interface HistoryEntry {
  id: number;
  edited: boolean;
  removed_by: string | null;
  from_name: string;
  from_uid: string;
  text: string;
  time_ms: number;
  attachment: Attachment | null;
}

/** A file shared in the chat; `image` is judged by the server from the content. */
export interface Attachment {
  id: string;
  name: string;
  size: number;
  image: boolean;
}

/** Same as `MAX_INLINE_IMAGE` in the Rust client. */
export const MAX_INLINE_IMAGE = 8 * 1024 * 1024;

export interface UploadProgress {
  name: string;
  sent: number;
  size: number;
  done: boolean;
}

export interface InstanceAdminInfo {
  uid: string;
  name: string;
}

export interface InstanceSettings {
  max_connections_per_ip: number;
}

export interface ServerSettings {
  name: string;
  description: string;
  max_clients: number;
  max_channels: number;
  min_security_level: number;
  has_password: boolean;
  icon: Icon;
  default_channel: number;
  chat_history: boolean;
  channel_files: boolean;
  quota: VServerQuota;
  channel_files_disabled_by_operator: boolean;
}

export type PasswordChange = "Keep" | "Remove" | { Set: string };

export type ServerSettingsUpdate = Omit<
  ServerSettings,
  "has_password" | "quota" | "channel_files_disabled_by_operator"
> & { password: PasswordChange };

/** A file or folder in a channel's file storage. */
export interface ChannelFileInfo {
  id: number;
  parent: number | null;
  name: string;
  folder: boolean;
  size: number;
  sha256: string;
  uploader_uid: string;
  uploader_name: string;
  /** Unix seconds. */
  uploaded_at: number;
}

export interface ChannelFilesEvent {
  channel: number;
  entries: ChannelFileInfo[];
  used: number;
  capacity: number;
  max_file: number;
}

export type TransferState = "queued" | "hashing" | "waiting" | "running" | "verifying" | "done" | "failed";

export interface TransferView {
  id: number;
  upload: boolean;
  name: string;
  path: string;
  size: number;
  done: number;
  state: TransferState;
  error: string | null;
  server: string;
}

export interface Snapshot {
  connected: boolean;
  instance_admin: boolean;
  address: string;
  fingerprint: string;
  server_name: string;
  description: string;
  max_clients: number;
  has_password: boolean;
  server_icon: Icon;
  /** Channels have file storage here. */
  channel_files: boolean;
  my_id: number;
  default_channel: number;
  channels: ChannelInfo[];
  clients: ClientInfo[];
  groups: GroupView[];
  perms: Perms;
  /** Enough talk power (or permission) to be heard in our channel. */
  can_talk_here: boolean;
  server_version: string;
  channel_groups: GroupView[];
  default_channel_group: number;
  /** Our rights per channel: server group plus channel group. */
  channel_perms: Record<number, Perms>;
}

export type TransmitMode = "voice_activation" | "push_to_talk" | "continuous";

export interface Bookmark {
  name: string;
  address: string;
  nickname: string;
  password?: string | null;
  /** Channel path such as "Gaming/CS" to join after connecting. */
  default_channel?: string | null;
  /** Folder in the favorites list; null for the top level. */
  folder?: string | null;
  /** Identity to connect with; null = the default one. */
  identity?: string | null;
}

export interface Settings {
  nickname: string;
  last_address: string;
  bookmarks: Bookmark[];
  input_device: string | null;
  output_device: string | null;
  transmit_mode: TransmitMode;
  vad_threshold_db: number;
  noise_suppression: boolean;
  echo_cancellation: boolean;
  auto_gain: boolean;
  input_gain: number;
  output_volume: number;
  ptt_shortcut: string;
  user_volumes: Record<string, number>;
  sounds_enabled: boolean;
  sounds_volume: number;
  close_to_tray: boolean;
  /** No taskbar button, only the icon next to the clock. */
  hide_from_taskbar: boolean;
  local_mutes: string[];
  /** Favorites folders in their order (also empty ones). */
  bookmark_folders: string[];
  profile: Profile;
  /** Hear servers in background tabs (talking is only ever in the front one). */
  hear_background: boolean;
  /** Global toggle keys; "" = none. */
  hotkeys: { mute: string; deafen: string; away: string };
  theme: "dark" | "light" | "system";
  /** Chat next to the channel tree or below it. */
  chat_layout: "side" | "bottom";
  font_scale: number;
  desktop_notifications: boolean;
  /** Identity used unless a favorite names another one. */
  default_identity: string;
  /** While connected, favorites open in a new tab (else they replace the current server). */
  favorites_new_tab: boolean;
  check_updates: boolean;
  activity: Activity;
}

/** Shows a running game or program instead of the own status. */
export interface Activity {
  enabled: boolean;
  /** Text for games, "{spiel}" stands for the name. */
  template: string;
  /** The first running one counts. `text` is the whole status, or for a game the name used in the template. */
  programs: { program: string; text: string; game: boolean }[];
  /** Games that are never shown. */
  hidden: string[];
}

export interface IdentityView {
  id: string;
  name: string;
  uid: string;
  security_level: number;
  is_default: boolean;
}

export type WindowKind =
  | "settings"
  | "profile"
  | "favorites"
  | "license"
  | "thirdparty"
  | "about"
  | "update"
  | "channel"
  | "description"
  | "server"
  | "groups"
  | "keys"
  | "clients"
  | "banlist"
  | "instance"
  | "invite"
  | "files";

/** `mark` is the `ChannelInfo.description` this text belongs to. */
export interface ChannelDescription {
  channel: number;
  mark: number;
  text: string;
}

/** An event that belongs to one server tab. */
interface TabPayload<T> {
  tab: number;
  data: T;
}

export interface TabInfo {
  id: number;
  title: string;
  connection: ConnectionState;
  server_icon: Icon;
}

export interface TabsEvent {
  tabs: TabInfo[];
  /** The tab in front: the one we talk in. */
  focused: number;
}

export type ConnectionState =
  | { state: "connected" }
  | { state: "reconnecting"; attempt: number; delay_secs: number }
  | { state: "disconnected" };

export interface ChatEvent {
  /** 0 for lines the client makes up itself (and old stored ones). */
  id: number;
  target: TextTarget;
  from: number;
  from_name: string;
  text: string;
  time_ms: number;
  system: boolean;
  attachment: Attachment | null;
  edited?: boolean;
  /** Removed by this moderator: text and attachment are gone. */
  removed_by?: string | null;
}

export interface Notice {
  level: "error" | "info";
  text: string;
}

export interface Device {
  id: string;
  name: string;
}

/** Control messages the UI may send; same shape as the Rust `ClientMsg` enum. */
export type ClientMsg =
  | { JoinChannel: { channel: number; password: string | null } }
  | { SendText: { target: TextTarget; text: string } }
  | {
      CreateChannel: {
        parent: number | null;
        name: string;
        topic: string;
        password: string | null;
        codec: Codec;
        icon: Icon;
        needed_talk_power: number;
        access: ChannelAccess;
        lifetime: ChannelLifetime;
        style: ChannelStyle;
      };
    }
  | {
      EditChannel: {
        channel: number;
        name: string | null;
        topic: string | null;
        /** "" removes the password, null leaves it unchanged. */
        password: string | null;
        codec: Codec | null;
        icon: Icon | null;
        needed_talk_power: number | null;
        access: ChannelAccess | null;
        lifetime: ChannelLifetime | null;
        style: ChannelStyle | null;
      };
    }
  | { GetChannelDescription: { channel: number } }
  | { SetChannelDescription: { channel: number; text: string } }
  | { DeleteChannel: { channel: number } }
  | { MoveChannel: { channel: number; parent: number | null; after: number | null } }
  | { MoveClient: { client: number; channel: number } }
  | { KickClient: { client: number; reason: string } }
  | { SetClientGroup: { client: number; group: number } }
  | { UsePrivilegeKey: { key: string } }
  | { BanClient: { client: number; reason: string; duration_secs: number | null; ban_ip: boolean } }
  | "ListBans"
  | { Unban: { ban: number } }
  | "GetServerSettings"
  | { SetServerSettings: ServerSettingsUpdate }
  | { ListChannelFiles: { channel: number } }
  | { CreateFileFolder: { channel: number; parent: number | null; name: string } }
  | { RenameChannelFile: { channel: number; id: number; name: string } }
  | { DeleteChannelFile: { channel: number; id: number } }
  | { UploadIcon: { data: number[] } }
  | { CreateGroup: { name: string; permissions: number; talk_power: number; icon: Icon } }
  | {
      EditGroup: {
        group: number;
        name: string | null;
        permissions: number | null;
        talk_power: number | null;
        icon: Icon | null;
      };
    }
  | { RequestTalk: { message: string | null } }
  | { SetTalker: { client: number; talker: boolean } }
  | { GetProfile: { client: number } }
  | { ListGroupMembers: { group: number } }
  | { ListKnownClients: { query: string; offset: number } }
  | { CreateChannelGroup: { name: string; permissions: number; talk_power: number; icon: Icon } }
  | {
      EditChannelGroup: {
        group: number;
        name: string | null;
        permissions: number | null;
        talk_power: number | null;
        icon: Icon | null;
      };
    }
  | { DeleteChannelGroup: { group: number } }
  | { SetChannelGroup: { channel: number; uid: string; group: number } }
  | { ListChannelGroupMembers: { channel: number } }
  | { KickFromChannel: { client: number; reason: string } }
  | { DeleteMessage: { id: number } }
  | { EditMessage: { id: number; text: string } }
  | { SetUserGroup: { uid: string; group: number } }
  | { DeleteGroup: { group: number } }
  | { CreatePrivilegeKey: { group: number; description: string } }
  | "ListPrivilegeKeys"
  | { DeletePrivilegeKey: { key: string } }
  | { CreateInvite: { description: string; lifetime_secs: number | null; max_uses: number | null } }
  | "ListInvites"
  | { DeleteInvite: { token: string } }
  | { SetAway: { message: string | null } }
  | { Poke: { client: number; message: string } }
  | { UseInstanceKey: { key: string } }
  | "ListVServers"
  | { CreateVServer: { slug: string; name: string; quota: VServerQuota } }
  | { UpdateVServer: { id: number; name: string | null; enabled: boolean | null; quota: VServerQuota | null } }
  | { DeleteVServer: { id: number } }
  | { CreateVServerAdminKey: { id: number } }
  | { SetInstanceSettings: InstanceSettings }
  | "CreateInstanceKey"
  | { RemoveInstanceAdmin: { uid: string } };

export interface BanInfo {
  id: number;
  uid: string | null;
  ip: string | null;
  nickname: string;
  reason: string;
  banned_by: string;
  created_at: number;
  expires_at: number | null;
}

export const FINGERPRINT_MISMATCH = "FINGERPRINT_MISMATCH:";
/** First contact: the server's fingerprint, for the user to confirm. */
export const NEW_SERVER = "NEW_SERVER:";

export interface UpdateStatus {
  current: string;
  /** Newest published version, once a check succeeded. */
  latest: string | null;
  available: boolean;
  notes: string;
  /** This installation can replace itself. */
  installable: boolean;
  phase: "idle" | "checking" | "downloading" | "installing";
  progress: number | null;
  error: string | null;
}

export const api = {
  bootstrap: () => invoke<{ settings: Settings; uid: string; snapshot: Snapshot; tabs: TabsEvent }>("bootstrap"),
  newTab: () => invoke<number>("new_tab"),
  reconnectNow: () => invoke<void>("reconnect_now"),
  focusTab: (tab: number) => invoke<void>("focus_tab", { tab }),
  closeTab: (tab: number) => invoke<void>("close_tab", { tab }),
  tabSnapshot: (tab: number) => invoke<Snapshot>("tab_snapshot", { tab }),
  listDevices: () => invoke<{ inputs: Device[]; outputs: Device[] }>("list_devices"),
  runningPrograms: () => invoke<{ game: string | null; programs: string[] }>("running_programs"),
  saveSettings: (settings: Settings) => invoke<void>("save_settings", { settings }),
  connect: (
    address: string,
    nickname: string,
    password: string | null,
    link: { fingerprint: string | null; invite: string | null } | null = null,
    newTab = false,
    identity: string | null = null,
  ) =>
    invoke<void>("connect_server", {
      address,
      nickname,
      password,
      fingerprint: link?.fingerprint ?? null,
      invite: link?.invite ?? null,
      newTab,
      identity,
    }),
  listIdentities: () => invoke<IdentityView[]>("list_identities"),
  createIdentity: (name: string) => invoke<string>("create_identity", { name }),
  renameIdentity: (id: string, name: string) => invoke<void>("rename_identity", { id, name }),
  deleteIdentity: (id: string) => invoke<void>("delete_identity", { id }),
  setDefaultIdentity: (id: string) => invoke<void>("set_default_identity", { id }),
  /** False if the user cancelled the save dialog. */
  exportIdentity: (id: string, password: string | null) => invoke<boolean>("export_identity_file", { id, password }),
  pickIdentityFile: () => invoke<string | null>("pick_identity_file"),
  /** Fails with "PASSWORD_NEEDED" or "WRONG_PASSWORD" for protected files. */
  importIdentity: (path: string, password: string | null) => invoke<string>("import_identity_file", { path, password }),
  parseLink: (text: string) => invoke<InviteLink | null>("parse_link", { text }),
  takeInviteLink: () => invoke<string | null>("take_invite_link"),
  makeInviteLink: (token: string | null) => invoke<string>("make_invite_link", { token }),
  shareFile: (target: TextTarget, path: string | null) => invoke<void>("share_file", { target, path }),
  /** Windows: a file dropped onto the page, sent as content (there is no path). */
  shareDropped: async (target: TextTarget, file: File) =>
    invoke<void>("share_dropped", new Uint8Array(await file.arrayBuffer()), {
      headers: { "x-target": JSON.stringify(target), "x-name": encodeURIComponent(file.name) },
    }),
  fetchImage: (id: string) => invoke<string | null>("fetch_image", { id }),
  saveAttachment: (id: string, name: string) => invoke<void>("save_attachment", { id, name }),
  channelFilesUpload: (channel: number, folder: number | null) =>
    invoke<void>("channel_files_upload", { channel, folder }),
  channelFilesDownload: (channel: number, f: ChannelFileInfo) =>
    invoke<void>("channel_files_download", { channel, entry: f.id, name: f.name, size: f.size, sha256: f.sha256 }),
  transfersList: () => invoke<TransferView[]>("transfers_list"),
  transferCancel: (id: number) => invoke<void>("transfer_cancel", { id }),
  transferRetry: (id: number) => invoke<void>("transfer_retry", { id }),
  transfersClear: () => invoke<void>("transfers_clear"),
  trustFingerprint: (address: string, fingerprint: string) =>
    invoke<void>("trust_fingerprint", { address, fingerprint }),
  disconnect: () => invoke<void>("disconnect"),
  send: (msg: ClientMsg) => invoke<void>("send", { msg }),
  setVoiceState: (muted: boolean, deafened: boolean) => invoke<void>("set_voice_state", { muted, deafened }),
  setPtt: (pressed: boolean) => invoke<void>("set_ptt", { pressed }),
  setUserVolume: (uid: string, volume: number) => invoke<void>("set_user_volume", { uid, volume }),
  audioPreview: (on: boolean) => invoke<void>("audio_preview", { on }),
  requestIcon: (id: string) => invoke<string | null>("request_icon", { id }),
  requestAvatar: (id: string) => invoke<string | null>("request_avatar", { id }),
  setLocalMute: (uid: string, muted: boolean) => invoke<void>("set_local_mute", { uid, muted }),
  openLink: (url: string) => invoke<void>("open_link", { url }),
  copyText: (text: string) => invoke<void>("copy_text", { text }),
  quit: () => invoke<void>("quit_app"),
  updateStatus: () => invoke<UpdateStatus>("update_status"),
  updateCheck: () => invoke<void>("update_check"),
  updateInstall: () => invoke<void>("update_install"),
  /** Opens a dialog in its own window; `params` travels in the window's URL. */
  openWindow: (kind: WindowKind, params?: unknown) =>
    invoke<void>("open_window", {
      kind,
      params: params === undefined ? null : encodeURIComponent(JSON.stringify(params)),
    }),
  closeWindow: () => invoke<void>("close_window"),
  showWindow: () => invoke<void>("show_window"),
  setLoopback: (on: boolean) => invoke<void>("set_loopback", { on }),
  setEchoTest: (on: boolean) => invoke<void>("set_echo_test", { on }),
};

export interface Handlers {
  snapshot: (tab: number, s: Snapshot) => void;
  chat: (tab: number, c: ChatEvent) => void;
  tabs: (t: TabsEvent) => void;
  /** Settings changed (in any window). */
  settings: (s: Settings) => void;
  notice: (n: Notice) => void;
  speaking: (ids: number[]) => void;
  level: (db: number) => void;
  ptt: (pressed: boolean) => void;
  banlist: (bans: BanInfo[]) => void;
  serverSettings: (s: ServerSettings) => void;
  icon: (id: string, url: string) => void;
  iconUploaded: (id: string) => void;
  keys: (keys: PrivilegeKeyInfo[]) => void;
  groupMembers: (m: { group: number; members: GroupMember[] }) => void;
  knownClients: (k: { total: number; offset: number; entries: KnownClient[] }) => void;
  channelGroupMembers: (m: { channel: number; members: ChannelGroupMember[] }) => void;
  channelFiles: (tab: number, f: ChannelFilesEvent) => void;
  channelFilesChanged: (tab: number, channel: number) => void;
  channelDescription: (tab: number, d: ChannelDescription) => void;
  transfers: (list: TransferView[]) => void;
  keyCreated: (key: string) => void;
  connection: (tab: number, state: ConnectionState) => void;
  ping: (ms: number) => void;
  poke: (p: { from: number; from_name: string; message: string }) => void;
  vservers: (v: { vservers: VServerInfo[]; settings: InstanceSettings; admins: InstanceAdminInfo[] }) => void;
  instanceKey: (key: string) => void;
  history: (tab: number, h: { channel: number | null; entries: HistoryEntry[] }) => void;
  messageRemoved: (tab: number, m: { id: number; removed_by: string | null }) => void;
  messageEdited: (tab: number, m: { id: number; text: string }) => void;
  vserverKey: (k: { id: number; key: string }) => void;
  invites: (list: InviteInfo[]) => void;
  inviteCreated: (token: string) => void;
  inviteLink: () => void;
  avatar: (id: string, url: string) => void;
  profile: (p: { client: number; about: string; connected_secs: number }) => void;
  fileImage: (tab: number, e: { id: string; url: string | null }) => void;
  uploadProgress: (p: UploadProgress) => void;
}

export async function subscribe(h: Partial<Handlers>): Promise<UnlistenFn> {
  const offs = await Promise.all([
    listen<TabPayload<Snapshot>>("snapshot", (e) => h.snapshot?.(e.payload.tab, e.payload.data)),
    listen<TabPayload<ChatEvent>>("chat", (e) => h.chat?.(e.payload.tab, e.payload.data)),
    listen<TabPayload<{ id: number; removed_by: string | null }>>("message-removed", (e) =>
      h.messageRemoved?.(e.payload.tab, e.payload.data),
    ),
    listen<TabPayload<{ id: number; text: string }>>("message-edited", (e) =>
      h.messageEdited?.(e.payload.tab, e.payload.data),
    ),
    listen<TabPayload<ChannelFilesEvent>>("channel-files", (e) => h.channelFiles?.(e.payload.tab, e.payload.data)),
    listen<TabPayload<ChannelDescription>>("channel-description", (e) =>
      h.channelDescription?.(e.payload.tab, e.payload.data),
    ),
    listen<TabPayload<number>>("channel-files-changed", (e) =>
      h.channelFilesChanged?.(e.payload.tab, e.payload.data),
    ),
    listen<TransferView[]>("transfers", (e) => h.transfers?.(e.payload)),
    listen<TabsEvent>("tabs", (e) => h.tabs?.(e.payload)),
    listen<Settings>("settings", (e) => h.settings?.(e.payload)),
    listen<Notice>("notice", (e) => h.notice?.(e.payload)),
    listen<number[]>("speaking", (e) => h.speaking?.(e.payload)),
    listen<number>("level", (e) => h.level?.(e.payload)),
    listen<boolean>("ptt", (e) => h.ptt?.(e.payload)),
    listen<BanInfo[]>("banlist", (e) => h.banlist?.(e.payload)),
    listen<ServerSettings>("server-settings", (e) => h.serverSettings?.(e.payload)),
    listen<{ id: string; url: string }>("icon", (e) => h.icon?.(e.payload.id, e.payload.url)),
    listen<string>("icon-uploaded", (e) => h.iconUploaded?.(e.payload)),
    listen<PrivilegeKeyInfo[]>("keys", (e) => h.keys?.(e.payload)),
    listen<{ group: number; members: GroupMember[] }>("group-members", (e) => h.groupMembers?.(e.payload)),
    listen<{ total: number; offset: number; entries: KnownClient[] }>("known-clients", (e) =>
      h.knownClients?.(e.payload),
    ),
    listen<{ channel: number; members: ChannelGroupMember[] }>("channel-group-members", (e) =>
      h.channelGroupMembers?.(e.payload),
    ),
    listen<string>("key-created", (e) => h.keyCreated?.(e.payload)),
    listen<TabPayload<ConnectionState>>("connection", (e) => h.connection?.(e.payload.tab, e.payload.data)),
    listen<number>("ping", (e) => h.ping?.(e.payload)),
    listen<{ from: number; from_name: string; message: string }>("poke", (e) => h.poke?.(e.payload)),
    listen<{ vservers: VServerInfo[]; settings: InstanceSettings; admins: InstanceAdminInfo[] }>("vservers", (e) =>
      h.vservers?.(e.payload),
    ),
    listen<string>("instance-key", (e) => h.instanceKey?.(e.payload)),
    listen<TabPayload<{ channel: number | null; entries: HistoryEntry[] }>>("history", (e) =>
      h.history?.(e.payload.tab, e.payload.data),
    ),
    listen<{ id: number; key: string }>("vserver-key", (e) => h.vserverKey?.(e.payload)),
    listen<InviteInfo[]>("invites", (e) => h.invites?.(e.payload)),
    listen<string>("invite-created", (e) => h.inviteCreated?.(e.payload)),
    listen<null>("invite-link", () => h.inviteLink?.()),
    listen<{ id: string; url: string }>("avatar", (e) => h.avatar?.(e.payload.id, e.payload.url)),
    listen<{ client: number; about: string; connected_secs: number }>("profile", (e) => h.profile?.(e.payload)),
    listen<TabPayload<{ id: string; url: string | null }>>("file-image", (e) =>
      h.fileImage?.(e.payload.tab, e.payload.data),
    ),
    listen<UploadProgress>("upload-progress", (e) => h.uploadProgress?.(e.payload)),
  ]);
  return () => offs.forEach((off) => off());
}

export function errorText(e: unknown): string {
  return typeof e === "string" ? e : e instanceof Error ? e.message : JSON.stringify(e);
}
