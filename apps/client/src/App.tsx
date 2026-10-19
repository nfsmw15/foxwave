import { useCallback, useEffect, useMemo, useRef, useState, type MouseEvent } from "react";
import {
  api,
  errorText,
  NEW_SERVER,
  subscribe,
  type BanInfo,
  type Bookmark,
  type ConnectionState,
  type TabInfo,
  type PrivilegeKeyInfo,
  type InviteInfo,
  type InviteLink,
  type UploadProgress,
  type ChannelInfo,
  type ChatEvent,
  type ClientInfo,
  type Notice,
  type ServerSettings,
  type Settings,
  type Snapshot,
} from "./api";
import { ChannelTree } from "./ChannelTree";
import { Chat, chatKey, mentions, type ChatLine } from "./Chat";
import { ConnectDialog } from "./ConnectDialog";
import { SettingsDialog } from "./SettingsDialog";
import {
  BanDialog,
  BanListDialog,
  ChannelDialog,
  PromptDialog,
  ServerSettingsDialog,
  SpacerDialog,
  VolumeDialog,
} from "./Dialogs";
import { parseSpacer, SILENT_CHANNEL } from "./api";
import { ContextMenu, type MenuItem } from "./ContextMenu";
import { AvatarView, avatarArrived, iconArrived, iconUploaded, ToolIcon, type ToolIconName } from "./icons";
import { MenuBar, type Menu } from "./MenuBar";
import { ServerTabs } from "./ServerTabs";
import { AboutDialog, LicenseDialog, ThirdPartyDialog } from "./About";
import { ProfileEditDialog, ProfileViewDialog } from "./Profile";
import { GroupsDialog } from "./Groups";
import { InviteDialog } from "./Invite";
import { configureSounds, sounds } from "./sounds";
import { channelPath, FavoritesDialog, findChannelByPath } from "./Favorites";
import { appendHistory, loadHistory } from "./history";
import { InstanceDialog } from "./Instance";
import type { InstanceAdminInfo, InstanceSettings, VServerInfo } from "./api";

const EMPTY: Snapshot = {
  connected: false,
  instance_admin: false,
  address: "",
  fingerprint: "",
  server_name: "",
  description: "",
  max_clients: 0,
  has_password: false,
  server_icon: "Default",
  my_id: 0,
  default_channel: 0,
  channels: [],
  clients: [],
  groups: [],
  perms: {
    talk: false,
    send_text: false,
    create_channel: false,
    edit_channel: false,
    delete_channel: false,
    move_clients: false,
    kick_clients: false,
    ban_clients: false,
    assign_groups: false,
    join_without_password: false,
    edit_server: false,
    manage_groups: false,
    create_invites: false,
    upload_files: false,
    grant_talk: false,
  },
  can_talk_here: true,
};

type Dialog =
  | { kind: "connect"; link?: InviteLink; bookmark?: { bookmark: Bookmark; fingerprint: string } }
  | { kind: "settings" }
  | { kind: "channel"; parent: number | null; edit?: ChannelInfo }
  | { kind: "spacer"; parent: number | null; edit?: ChannelInfo }
  | { kind: "prompt"; title: string; label: string; secret?: boolean; onOk: (v: string) => void }
  | { kind: "volume"; client: ClientInfo }
  | { kind: "ban"; client: ClientInfo }
  | { kind: "banlist" }
  | { kind: "server" }
  | { kind: "groups" }
  | { kind: "favorites" }
  | { kind: "instance" }
  | { kind: "invite" }
  | { kind: "profile" }
  | { kind: "about" }
  | { kind: "license" }
  | { kind: "thirdParty" }
  | { kind: "viewProfile"; client: ClientInfo }
  | null;

/** The invite link the app was opened with, parsed. */
async function takeLink(): Promise<InviteLink | null> {
  const text = await api.takeInviteLink();
  return text ? api.parseLink(text) : null;
}

interface Toast extends Notice {
  id: number;
}

/** Everything that belongs to one server tab. */
interface TabData {
  snap: Snapshot;
  chats: Record<string, ChatLine[]>;
  unread: Record<string, number>;
  mentioned: Set<string>;
  /** The open chat tab ("server", "channel", "pm:<id>"). */
  chatTab: string;
  connection: ConnectionState;
}

const EMPTY_TAB: TabData = {
  snap: EMPTY,
  chats: {},
  unread: {},
  mentioned: new Set(),
  chatTab: "server",
  connection: { state: "disconnected" },
};

type Update<T> = T | ((old: T) => T);
const apply = <T,>(u: Update<T>, old: T): T => (typeof u === "function" ? (u as (o: T) => T)(old) : u);

export default function App() {
  const [tabData, setTabData] = useState<Record<number, TabData>>({});
  const [tabList, setTabList] = useState<TabInfo[]>([]);
  const [focusedTab, setFocusedTab] = useState(1);
  const tabDataRef = useRef(tabData);
  tabDataRef.current = tabData;
  const focusedRef = useRef(focusedTab);
  focusedRef.current = focusedTab;
  // The rest of the UI works on the tab in front.
  const { snap, chats, unread, mentioned, chatTab: tab, connection } = tabData[focusedTab] ?? EMPTY_TAB;

  const updateTab = useCallback(
    (id: number, f: (t: TabData) => TabData) => setTabData((all) => ({ ...all, [id]: f(all[id] ?? EMPTY_TAB) })),
    [],
  );
  const updateFocused = (f: (t: TabData) => TabData) => updateTab(focusedRef.current, f);
  const setChats = (u: Update<Record<string, ChatLine[]>>) => updateFocused((t) => ({ ...t, chats: apply(u, t.chats) }));
  const setUnread = (u: Update<Record<string, number>>) => updateFocused((t) => ({ ...t, unread: apply(u, t.unread) }));
  const setMentioned = (u: Update<Set<string>>) => updateFocused((t) => ({ ...t, mentioned: apply(u, t.mentioned) }));
  const setTab = (key: string) => updateFocused((t) => ({ ...t, chatTab: key }));

  const [settings, setSettings] = useState<Settings | null>(null);
  const [speaking, setSpeaking] = useState<Set<number>>(new Set());
  const [level, setLevel] = useState(-100);
  const [pttDown, setPttDown] = useState(false);
  const [dialog, setDialog] = useState<Dialog>(null);
  const [menu, setMenu] = useState<{ x: number; y: number; items: MenuItem[] } | null>(null);
  const [toasts, setToasts] = useState<Toast[]>([]);
  const [selectedChannel, setSelectedChannel] = useState<number | null>(null);
  const [bans, setBans] = useState<BanInfo[] | null>(null);
  const [serverSettings, setServerSettings] = useState<ServerSettings | null>(null);
  const [keys, setKeys] = useState<PrivilegeKeyInfo[] | null>(null);
  const [createdKey, setCreatedKey] = useState<string | null>(null);
  const [invites, setInvites] = useState<InviteInfo[] | null>(null);
  const [createdInvite, setCreatedInvite] = useState<string | null>(null);
  const [images, setImages] = useState<Record<string, string | null>>({});
  const [upload, setUpload] = useState<UploadProgress | null>(null);
  const [profileInfo, setProfileInfo] = useState<{ client: number; about: string; connected_secs: number } | null>(
    null,
  );
  const [ping, setPing] = useState<number | null>(null);
  const prevSnap = useRef<Snapshot>(EMPTY);
  /** Favorite we connected through, and its channel to join once connected. */
  const [activeBookmark, setActiveBookmark] = useState<Bookmark | null>(null);
  const pendingChannel = useRef<string | null>(null);
  const [vservers, setVservers] = useState<VServerInfo[] | null>(null);
  const [instanceSettings, setInstanceSettings] = useState<InstanceSettings | null>(null);
  const [vserverKey, setVserverKey] = useState<{ id: number; key: string } | null>(null);
  const [instanceAdmins, setInstanceAdmins] = useState<InstanceAdminInfo[]>([]);
  const [instanceKey, setInstanceKey] = useState<string | null>(null);


  const toast = useCallback((n: Notice) => {
    const id = Date.now() + Math.random();
    setToasts((t) => [...t, { ...n, id }]);
    setTimeout(() => setToasts((t) => t.filter((x) => x.id !== id)), 6000);
  }, []);

  /** A chat line for a tab; counts as unread unless it is the open chat of the tab in front. */
  const addChat = useCallback(
    (tabId: number, key: string, line: ChatLine, mention: boolean) =>
      updateTab(tabId, (t) => {
        const seen = tabId === focusedRef.current && key === t.chatTab;
        return {
          ...t,
          chats: { ...t.chats, [key]: [...(t.chats[key] ?? []), line].slice(-500) },
          unread: seen ? t.unread : { ...t.unread, [key]: (t.unread[key] ?? 0) + 1 },
          mentioned: mention && !seen ? new Set(t.mentioned).add(key) : t.mentioned,
        };
      }),
    [updateTab],
  );

  /** Local history only for private chats (by the peer's identity); server
   * and channel chat history comes from the server. */
  const historyScope = (key: string, s: Snapshot): string | null => {
    if (!key.startsWith("pm:")) return null;
    const peer = s.clients.find((c) => c.id === Number(key.slice(3)));
    return peer ? `pm:${peer.uid}` : null;
  };

  useEffect(() => {
    let off: (() => void) | undefined;
    let cancelled = false;
    subscribe({
      snapshot: (tabId, s) => updateTab(tabId, (t) => ({ ...t, snap: s })),
      tabs: (ev) => {
        setTabList(ev.tabs);
        setTabData((all) => {
          const keep: Record<number, TabData> = {};
          for (const t of ev.tabs) if (all[t.id]) keep[t.id] = all[t.id];
          return keep;
        });
        if (ev.focused !== focusedRef.current) {
          focusedRef.current = ev.focused;
          setFocusedTab(ev.focused);
          setSelectedChannel(null);
          setSpeaking(new Set());
          setPing(null);
          // The open chat of the tab we switch to counts as read now.
          updateTab(ev.focused, (t) => {
            const unread = { ...t.unread, [t.chatTab]: 0 };
            const mentioned = new Set(t.mentioned);
            mentioned.delete(t.chatTab);
            return { ...t, unread, mentioned };
          });
          api.tabSnapshot(ev.focused).then((s) => updateTab(ev.focused, (t) => ({ ...t, snap: s })), () => {});
        }
      },
      chat: (tabId, c: ChatEvent) => {
        const s = (tabDataRef.current[tabId] ?? EMPTY_TAB).snap;
        const key = chatKey(c.target, c.from, s.my_id);
        let mention = false;
        if (!c.system && c.from !== s.my_id) {
          const myName = s.clients.find((x) => x.id === s.my_id)?.nickname ?? "";
          mention = mentions(c.text, myName);
          (mention ? sounds.mention : sounds.message)();
        }
        const scope = historyScope(key, s);
        if (scope && !c.system && s.address) appendHistory(s.address, scope, c);
        addChat(tabId, key, { ...c }, mention);
      },
      notice: toast,
      speaking: (ids) => setSpeaking(new Set(ids)),
      level: setLevel,
      ptt: setPttDown,
      banlist: setBans,
      serverSettings: setServerSettings,
      icon: iconArrived,
      iconUploaded,
      keys: setKeys,
      keyCreated: setCreatedKey,
      connection: (tabId, c) => {
        const prev = (tabDataRef.current[tabId] ?? EMPTY_TAB).connection;
        if (c.state === "reconnecting" && prev.state === "connected") sounds.connectionLost();
        if (c.state === "connected" && prev.state === "reconnecting") sounds.connected();
        updateTab(tabId, (t) => ({ ...t, connection: c }));
        if (tabId === focusedRef.current && c.state !== "connected") setPing(null);
      },
      ping: setPing,
      vservers: (v) => {
        setVservers(v.vservers);
        setInstanceSettings(v.settings);
        setInstanceAdmins(v.admins);
      },
      instanceKey: setInstanceKey,
      history: (tabId, { channel, entries }) => {
        const s = (tabDataRef.current[tabId] ?? EMPTY_TAB).snap;
        const myUid = s.clients.find((c) => c.id === s.my_id)?.uid;
        const key = channel === null ? "server" : "channel";
        const lines: ChatLine[] = entries.map((e) => ({
          target: channel === null ? "Server" : "Channel",
          from: e.from_uid === myUid ? s.my_id : -1,
          from_name: e.from_name,
          text: e.text,
          time_ms: e.time_ms,
          system: false,
          old: true,
          attachment: e.attachment,
        }));
        // The server chat keeps lines that arrived meanwhile (e.g. the welcome
        // text); a channel's tab starts fresh with that channel's history.
        updateTab(tabId, (t) => ({
          ...t,
          chats: {
            ...t.chats,
            [key]: channel === null ? [...lines, ...(t.chats.server ?? []).filter((l) => !l.old)] : lines,
          },
        }));
      },
      vserverKey: setVserverKey,
      invites: setInvites,
      fileImage: ({ id, url }) => setImages((m) => ({ ...m, [id]: url })),
      uploadProgress: setUpload,
      avatar: avatarArrived,
      profile: setProfileInfo,
      inviteCreated: setCreatedInvite,
      inviteLink: () =>
        takeLink().then((link) => link && setDialog({ kind: "connect", link })),
      poke: (p) => {
        sounds.poke();
        setToasts((t) => [
          ...t,
          { id: Date.now() + Math.random(), level: "info", text: `${p.from_name} stupst dich an${p.message ? `: ${p.message}` : ""}` },
        ]);
      },
    }).then((u) => (cancelled ? u() : (off = u)));
    api
      .bootstrap()
      .then((b) => {
        setSettings(b.settings);
        setTabList(b.tabs.tabs);
        focusedRef.current = b.tabs.focused;
        setFocusedTab(b.tabs.focused);
        updateTab(b.tabs.focused, (t) => ({ ...t, snap: b.snapshot }));
        return takeLink().then((link) => {
          if (link) setDialog({ kind: "connect", link });
          else if (!b.snapshot.connected) setDialog({ kind: "connect" });
        });
      })
      .catch((e) => toast({ level: "error", text: errorText(e) }));
    return () => {
      cancelled = true;
      off?.();
    };
  }, [addChat, toast, updateTab]);

  useEffect(() => {
    if (settings) configureSounds(settings.sounds_enabled, settings.sounds_volume);
  }, [settings]);

  // Sounds when someone enters or leaves our channel (not when we move ourselves).
  useEffect(() => {
    const prev = prevSnap.current;
    prevSnap.current = snap;
    if (!prev.connected || !snap.connected || prev.my_id !== snap.my_id || prev.address !== snap.address) return;
    const myChannel = (s: Snapshot) => s.clients.find((c) => c.id === s.my_id)?.channel;
    const channel = myChannel(snap);
    if (channel === undefined || channel !== myChannel(prev)) return;
    const inChannel = (s: Snapshot) =>
      new Set(s.clients.filter((c) => c.channel === channel && c.id !== s.my_id).map((c) => c.id));
    const before = inChannel(prev);
    const now = inChannel(snap);
    if ([...now].some((id) => !before.has(id))) sounds.join();
    else if ([...before].some((id) => !now.has(id))) sounds.leave();
  }, [snap]);

  const myChannelId = snap.clients.find((c) => c.id === snap.my_id)?.channel;

  // After connecting through a favorite, go to its default channel.
  useEffect(() => {
    const path = pendingChannel.current;
    if (!snap.connected || !path || !myChannelId) return;
    pendingChannel.current = null;
    const ch = findChannelByPath(snap.channels, path);
    if (ch) joinChannel(ch);
    else toast({ level: "info", text: `Standardkanal „${path}“ gibt es auf diesem Server nicht` });
  }, [snap.connected, myChannelId]);

  // Nobody is speaking once the connection is gone.
  useEffect(() => {
    if (!snap.connected) {
      setSpeaking(new Set());
    }
  }, [snap.connected]);

  const me = snap.clients.find((c) => c.id === snap.my_id);
  const inSilentChannel = snap.channels.find((c) => c.id === me?.channel)?.needed_talk_power === SILENT_CHANNEL;
  const clientsById = useMemo(() => new Map(snap.clients.map((c) => [c.id, c])), [snap.clients]);

  const run = (p: Promise<unknown>) => p.catch((e) => toast({ level: "error", text: errorText(e) }));

  const joinChannel = (ch: ChannelInfo) => {
    if (!me || me.channel === ch.id) return;
    if (ch.has_password && !snap.perms.join_without_password) {
      setDialog({
        kind: "prompt",
        title: `„${ch.name}“ betreten`,
        label: "Kanal-Passwort",
        secret: true,
        onOk: (pw) => run(api.send({ JoinChannel: { channel: ch.id, password: pw } })),
      });
    } else {
      run(api.send({ JoinChannel: { channel: ch.id, password: null } }));
    }
  };

  const moveClient = (client: ClientInfo, channel: ChannelInfo) => {
    if (client.id === snap.my_id) joinChannel(channel);
    else run(api.send({ MoveClient: { client: client.id, channel: channel.id } }));
  };

  const channelMenu = (ch: ChannelInfo, x: number, y: number) => {
    const items: MenuItem[] = [{ label: "Betreten", action: () => joinChannel(ch), disabled: me?.channel === ch.id }];
    if (activeBookmark && settings)
      items.push({
        label: "Als meinen Standardkanal setzen",
        action: () => {
          const path = channelPath(snap.channels, ch.id);
          const bookmarks = settings.bookmarks.map((b) =>
            b.address === activeBookmark.address ? { ...b, default_channel: path } : b,
          );
          run(saveSettings({ ...settings, bookmarks }));
          toast({ level: "info", text: `„${path}“ ist jetzt dein Standardkanal für ${activeBookmark.name}` });
        },
      });
    if (snap.perms.create_channel)
      items.push({ label: "Unterkanal erstellen …", action: () => setDialog({ kind: "channel", parent: ch.id }) });
    const isSpacer = parseSpacer(ch.name) !== null;
    if (snap.perms.create_channel)
      items.push({ label: "Trenner einfügen …", action: () => setDialog({ kind: "spacer", parent: ch.parent }) });
    if (snap.perms.edit_channel)
      items.push({
        label: isSpacer ? "Trenner bearbeiten …" : "Bearbeiten …",
        action: () => setDialog({ kind: isSpacer ? "spacer" : "channel", parent: ch.parent, edit: ch }),
      });
    if (snap.perms.delete_channel)
      items.push({
        label: "Löschen",
        danger: true,
        action: () => run(api.send({ DeleteChannel: { channel: ch.id } })),
      });
    if (items.length) setMenu({ x, y, items });
  };

  const openProfile = (c: ClientInfo) => {
    setProfileInfo(null);
    setDialog({ kind: "viewProfile", client: c });
    run(api.send({ GetProfile: { client: c.id } }));
  };

  const requestTalk = () =>
    setDialog({
      kind: "prompt",
      title: "Ums Wort bitten",
      label: "Nachricht (optional)",
      onOk: (message) => run(api.send({ RequestTalk: { message } })),
    });

  const clientMenu = (c: ClientInfo, x: number, y: number) => {
    const self = c.id === snap.my_id;
    const items: MenuItem[] = [{ label: "Profil anzeigen", action: () => openProfile(c) }];
    if (self) {
      items.push({ label: "Mein Profil bearbeiten …", action: () => setDialog({ kind: "profile" }) });
      if (c.talk_request !== null)
        items.push({ label: "Wortmeldung zurückziehen", action: () => run(api.send({ RequestTalk: { message: null } })) });
      else if (!snap.can_talk_here && !inSilentChannel) items.push({ label: "Ums Wort bitten …", action: requestTalk });
    }
    if (snap.perms.grant_talk) {
      const ch = snap.channels.find((x) => x.id === c.channel);
      if (c.talker)
        items.push({ label: "Sprecherlaubnis entziehen", action: () => run(api.send({ SetTalker: { client: c.id, talker: false } })) });
      else if (ch?.needed_talk_power !== SILENT_CHANNEL && (c.talk_request !== null || (ch?.needed_talk_power ?? 0) > 0)) {
        items.push({ label: "Sprecherlaubnis erteilen", action: () => run(api.send({ SetTalker: { client: c.id, talker: true } })) });
        if (c.talk_request !== null)
          items.push({
            label: "Wortmeldung ablehnen",
            action: () => run(api.send({ SetTalker: { client: c.id, talker: false } })),
          });
      }
    }
    if (!self) {
      items.push({ label: "Private Nachricht", action: () => openPrivate(c) });
      if (snap.perms.send_text)
        items.push({
          label: "Anstupsen …",
          action: () =>
            setDialog({
              kind: "prompt",
              title: `${c.nickname} anstupsen`,
              label: "Nachricht (optional)",
              onOk: (message) => run(api.send({ Poke: { client: c.id, message } })),
            }),
        });
      items.push({ label: "Lautstärke …", action: () => setDialog({ kind: "volume", client: c }) });
      const muted = settings?.local_mutes.includes(c.uid) ?? false;
      items.push({
        label: muted ? "Lokal wieder hören" : "Lokal stummschalten",
        action: () => {
          run(api.setLocalMute(c.uid, !muted));
          if (settings)
            setSettings({
              ...settings,
              local_mutes: muted ? settings.local_mutes.filter((u) => u !== c.uid) : [...settings.local_mutes, c.uid],
            });
        },
      });
    }
    if (!self && snap.perms.move_clients && me && c.channel !== me.channel)
      items.push({
        label: "In meinen Kanal holen",
        action: () => run(api.send({ MoveClient: { client: c.id, channel: me.channel } })),
      });
    if (!self && snap.perms.assign_groups)
      for (const g of snap.groups.filter((g) => g.assignable))
        items.push({
          label: `Gruppe: ${g.name}`,
          disabled: c.group === g.id,
          action: () => run(api.send({ SetClientGroup: { client: c.id, group: g.id } })),
        });
    if (!self && snap.perms.ban_clients)
      items.push({ label: "Bannen …", danger: true, action: () => setDialog({ kind: "ban", client: c }) });
    if (!self && snap.perms.kick_clients)
      items.push({
        label: "Vom Server kicken …",
        danger: true,
        action: () =>
          setDialog({
            kind: "prompt",
            title: `${c.nickname} kicken`,
            label: "Grund (optional)",
            onOk: (reason) => run(api.send({ KickClient: { client: c.id, reason } })),
          }),
      });
    if (items.length) setMenu({ x, y, items });
  };

  const openServerSettings = () => {
    setServerSettings(null);
    setDialog({ kind: "server" });
    run(api.send("GetServerSettings"));
  };

  const openBanList = () => {
    setBans(null);
    setDialog({ kind: "banlist" });
    run(api.send("ListBans"));
  };

  const openGroups = () => {
    setKeys(null);
    setCreatedKey(null);
    setDialog({ kind: "groups" });
    if (snap.perms.assign_groups) run(api.send("ListPrivilegeKeys"));
  };

  const openInvite = () => {
    setInvites(null);
    setCreatedInvite(null);
    setDialog({ kind: "invite" });
    if (snap.has_password && snap.perms.create_invites) run(api.send("ListInvites"));
  };

  const redeemInstanceKey = () =>
    setDialog({
      kind: "prompt",
      title: "Instanz-Schlüssel einlösen",
      label: "Schlüssel",
      onOk: (key) => run(api.send({ UseInstanceKey: { key } })),
    });

  const redeemKey = () =>
    setDialog({
      kind: "prompt",
      title: "Berechtigungsschlüssel einlösen",
      label: "Schlüssel",
      onOk: (key) => run(api.send({ UsePrivilegeKey: { key } })),
    });

  /** What may be done with the server; shared by its context menu and the menu bar. */
  const serverItems = (): MenuItem[] => {
    const items: MenuItem[] = [{ label: "Einladen …", action: openInvite }];
    if (snap.instance_admin)
      items.push({
        label: "Instanz verwalten …",
        action: () => {
          setVservers(null);
          setVserverKey(null);
          setInstanceKey(null);
          setDialog({ kind: "instance" });
          run(api.send("ListVServers"));
        },
      });
    if (snap.perms.edit_server) items.push({ label: "Server bearbeiten …", action: openServerSettings });
    if (snap.perms.create_channel) {
      items.push({ label: "Kanal erstellen …", action: () => setDialog({ kind: "channel", parent: null }) });
      items.push({ label: "Trenner einfügen …", action: () => setDialog({ kind: "spacer", parent: null }) });
    }
    if (snap.perms.manage_groups || snap.perms.assign_groups)
      items.push({ label: "Gruppen & Rechte …", action: openGroups });
    if (snap.perms.ban_clients) items.push({ label: "Bannliste …", action: openBanList });
    return items;
  };

  const serverMenu = (x: number, y: number) => {
    const items = serverItems();
    if (!snap.instance_admin) items.push({ separator: true }, { label: "Instanz-Schlüssel einlösen …", action: redeemInstanceKey });
    setMenu({ x, y, items });
  };

  const openTab = (key: string) => {
    setTab(key);
    setUnread((u) => ({ ...u, [key]: 0 }));
    setMentioned((m) => {
      if (!m.has(key)) return m;
      const next = new Set(m);
      next.delete(key);
      return next;
    });
  };

  const openPrivate = (c: ClientInfo) => {
    const key = `pm:${c.id}`;
    setChats((all) => (all[key] ? all : { ...all, [key]: loadHistory(snap.address, `pm:${c.uid}`) }));
    openTab(key);
  };

  const toggleAway = () => {
    if (!me) return;
    if (me.away !== null) {
      run(api.send({ SetAway: { message: null } }));
    } else {
      setDialog({
        kind: "prompt",
        title: "Abwesend",
        label: "Nachricht (optional), z. B. „Bin essen“",
        onOk: (message) => run(api.send({ SetAway: { message } })),
      });
    }
  };

  const connectBookmark = async (b: Bookmark) => {
    setDialog(null);
    try {
      // A connected tab stays; the favorite opens next to it.
      await api.connect(b.address, b.nickname, b.password ?? null, null, snap.connected);
      afterConnect(b);
    } catch (e) {
      const text = errorText(e);
      if (text.startsWith(NEW_SERVER)) {
        setDialog({ kind: "connect", bookmark: { bookmark: b, fingerprint: text.slice(NEW_SERVER.length) } });
        return;
      }
      toast({ level: "error", text });
      setDialog({ kind: "connect" });
    }
  };

  const afterConnect = (b: Bookmark | null) => {
    setChats({});
    setUnread({});
    openTab("server");
    setActiveBookmark(b);
    pendingChannel.current = b?.default_channel || null;
  };

  const favoritesMenu = (x: number, y: number) => {
    const items: MenuItem[] = (settings?.bookmarks ?? []).map((b) => ({
      label: b.name || b.address,
      action: () => connectBookmark(b),
    }));
    items.push({ label: "Favoriten verwalten …", action: () => setDialog({ kind: "favorites" }) });
    setMenu({ x, y, items });
  };

  const toggleMute = () => {
    if (!me) return;
    (me.muted ? sounds.micOn : sounds.micOff)();
    run(api.setVoiceState(!me.muted, me.deafened));
  };
  const toggleDeafen = () => {
    if (!me) return;
    (me.deafened ? sounds.micOn : sounds.micOff)();
    run(api.setVoiceState(me.muted, !me.deafened));
  };

  const ptt = (pressed: boolean) => {
    setPttDown(pressed);
    run(api.setPtt(pressed));
  };

  const saveSettings = async (s: Settings) => {
    await api.saveSettings(s);
    setSettings(s);
  };

  const groupName = (id: number) => snap.groups.find((g) => g.id === id)?.name ?? "";
  const transmitting = speaking.has(snap.my_id);

  /** An empty tab in front, then the connect dialog for it. */
  const newServerTab = () =>
    run(
      api.newTab().then(() => {
        setDialog({ kind: "connect" });
      }),
    );

  const bookmarkCurrent = () => {
    if (!settings || !snap.connected) return;
    const name = snap.server_name || snap.address;
    run(
      saveSettings({
        ...settings,
        bookmarks: [
          ...settings.bookmarks.filter((b) => b.address !== snap.address),
          { name, address: snap.address, nickname: me?.nickname ?? settings.nickname, password: null, default_channel: null },
        ],
      }),
    );
    toast({ level: "info", text: `„${name}“ zu den Favoriten hinzugefügt` });
  };

  const menus: Menu[] = [
    {
      label: "Verbindung",
      items: [
        { label: "Verbinden …", action: () => setDialog({ kind: "connect" }) },
        { label: "Neuer Server-Tab", action: newServerTab },
        { label: "Trennen", disabled: !snap.connected, action: () => run(api.disconnect()) },
        {
          label: "Tab schließen",
          disabled: tabList.length <= 1 && !snap.connected,
          action: () => run(api.closeTab(focusedTab)),
        },
        { separator: true },
        { label: "Beenden", action: () => run(api.quit()) },
      ],
    },
    {
      label: "Favoriten",
      items: [
        ...(settings?.bookmarks ?? []).map((b) => ({ label: b.name || b.address, action: () => connectBookmark(b) })),
        ...((settings?.bookmarks.length ?? 0) > 0 ? [{ separator: true } as const] : []),
        { label: "Aktuellen Server hinzufügen", disabled: !snap.connected, action: bookmarkCurrent },
        { label: "Favoriten verwalten …", action: () => setDialog({ kind: "favorites" }) },
      ],
    },
    {
      label: "Nutzer",
      items: [
        { label: "Mikrofon stumm", checked: !!me?.muted, disabled: !me, action: toggleMute },
        { label: "Ton aus", checked: !!me?.deafened, disabled: !me, action: toggleDeafen },
        { label: "Abwesend …", checked: me?.away != null, disabled: !me, action: toggleAway },
        { separator: true },
        me?.talk_request != null
          ? { label: "Wortmeldung zurückziehen", action: () => run(api.send({ RequestTalk: { message: null } })) }
          : { label: "Ums Wort bitten …", disabled: !me || snap.can_talk_here || inSilentChannel, action: requestTalk },
        { separator: true },
        { label: "Profil bearbeiten …", action: () => setDialog({ kind: "profile" }) },
        { label: "Berechtigungsschlüssel einlösen …", disabled: !snap.connected, action: redeemKey },
        ...(snap.instance_admin
          ? []
          : [{ label: "Instanz-Schlüssel einlösen …", disabled: !snap.connected, action: redeemInstanceKey }]),
      ],
    },
    {
      label: "Server",
      items: snap.connected ? serverItems() : [{ label: "Nicht verbunden", disabled: true, action: () => {} }],
    },
    {
      label: "Extras",
      items: [{ label: "Einstellungen …", action: () => setDialog({ kind: "settings" }) }],
    },
    {
      label: "Hilfe",
      items: [
        { label: "Lizenz (AGPL-3.0) …", action: () => setDialog({ kind: "license" }) },
        { label: "Drittanbieter-Lizenzen …", action: () => setDialog({ kind: "thirdParty" }) },
        { separator: true },
        { label: "Über VoiceChat …", action: () => setDialog({ kind: "about" }) },
      ],
    },
  ];

  return (
    <div className="app" onClick={() => setMenu(null)}>
      <MenuBar menus={menus} />
      <header className="toolbar">
        {snap.connected ? (
          <ToolButton icon="disconnect" label="Trennen" onClick={() => run(api.disconnect())} />
        ) : (
          <ToolButton icon="connect" label="Verbinden …" tone="accent" onClick={() => setDialog({ kind: "connect" })} />
        )}
        <ToolButton
          icon="star"
          label="Favoriten"
          dropdown
          onClick={(e) => {
            e.stopPropagation();
            const r = e.currentTarget.getBoundingClientRect();
            favoritesMenu(r.left, r.bottom + 4);
          }}
        />
        <span className="sep" />
        <ToolButton
          icon={me?.muted ? "micOff" : "mic"}
          label={me?.muted ? "Mikrofon einschalten" : "Mikrofon stummschalten"}
          tone={me?.muted ? "danger" : undefined}
          disabled={!me}
          onClick={toggleMute}
        />
        <ToolButton
          icon={me?.deafened ? "soundOff" : "sound"}
          label={me?.deafened ? "Ton einschalten" : "Ton stummschalten"}
          tone={me?.deafened ? "danger" : undefined}
          disabled={!me}
          onClick={toggleDeafen}
        />
        <ToolButton
          icon="away"
          label={me?.away != null ? `Wieder da (abwesend${me.away ? `: ${me.away}` : ""})` : "Als abwesend markieren"}
          tone={me?.away != null ? "warn" : undefined}
          disabled={!me}
          onClick={toggleAway}
        />
        {settings?.transmit_mode === "push_to_talk" && (
          <button
            className={pttDown ? "icon-btn ptt active" : "icon-btn ptt"}
            disabled={!me}
            onPointerDown={() => ptt(true)}
            onPointerUp={() => ptt(false)}
            onPointerLeave={() => pttDown && ptt(false)}
            title={`Gedrückt halten zum Sprechen (Taste: ${settings.ptt_shortcut})`}
            aria-label="Sprechen"
          >
            <ToolIcon name="ptt" />
            <span className="icon-btn-text">Sprechen</span>
          </button>
        )}
        {snap.connected && !snap.can_talk_here && me && !inSilentChannel && (
          <ToolButton
            icon="hand"
            label={
              me.talk_request !== null
                ? "Wortmeldung zurückziehen"
                : "Ums Wort bitten – deine Sprechkraft reicht in diesem Kanal nicht"
            }
            tone={me.talk_request !== null ? "warn-filled" : "warn"}
            onClick={() => (me.talk_request !== null ? run(api.send({ RequestTalk: { message: null } })) : requestTalk())}
          />
        )}
        {snap.connected && (
          <>
            <span className="sep" />
            {snap.perms.create_channel && (
              <ToolButton icon="channelAdd" label="Kanal erstellen …" onClick={() => setDialog({ kind: "channel", parent: null })} />
            )}
            <ToolButton icon="invite" label="Einladen …" onClick={openInvite} />
          </>
        )}
        <span className="grow" />
        <button className="icon-btn profile-btn" title="Mein Profil" aria-label="Mein Profil" onClick={() => setDialog({ kind: "profile" })}>
          <AvatarView id={me?.avatar ?? null} name={settings?.nickname || "?"} size={22} />
        </button>
        <ToolButton icon="settings" label="Einstellungen" onClick={() => setDialog({ kind: "settings" })} />
      </header>

      {(tabList.length > 1 || snap.connected) && (
        <ServerTabs
          tabs={tabList}
          focused={focusedTab}
          unread={(id) => Object.values(tabData[id]?.unread ?? {}).reduce((a, b) => a + b, 0)}
          onFocus={(id) => run(api.focusTab(id))}
          onClose={(id) => run(api.closeTab(id))}
          onNew={newServerTab}
        />
      )}
      <main className="main">
        <section className="tree-pane">
          {snap.connected ? (
            <ChannelTree
              snap={snap}
              speaking={speaking}
              selected={selectedChannel}
              onSelect={setSelectedChannel}
              onJoin={joinChannel}
              onChannelMenu={channelMenu}
              onClientMenu={clientMenu}
              onServerMenu={serverMenu}
              onMove={moveClient}
              groupName={groupName}
              localMutes={settings?.local_mutes ?? []}
              groupTalkPower={(id) => snap.groups.find((g) => g.id === id)?.talk_power ?? 0}
              groupFull={(id) => snap.groups.find((g) => g.id === id)?.full ?? false}
              onClientOpen={openProfile}
            />
          ) : (
            <div className="empty">Nicht verbunden</div>
          )}
        </section>
        <section className="chat-pane">
          <Chat
            snap={snap}
            chats={chats}
            unread={unread}
            tab={tab}
            onTab={openTab}
            onClose={(key) => {
              if (tab === key) openTab("server");
              setChats(({ [key]: _, ...rest }) => rest);
            }}
            clientsById={clientsById}
            mentioned={mentioned}
            images={images}
            upload={upload}
            onError={(e) => toast({ level: "error", text: e })}
          />
        </section>
      </main>

      <footer className="statusbar">
        <span className={snap.connected ? "dot online" : connection.state === "reconnecting" ? "dot waiting" : "dot"} />
        {connection.state === "reconnecting" && !snap.connected ? (
          <>
            <span>
              Verbindung verloren, neuer Versuch in {connection.delay_secs} s (Versuch {connection.attempt})
            </span>
            <button className="small" onClick={() => run(api.disconnect())}>
              Abbrechen
            </button>
          </>
        ) : (
          <span>
            {snap.connected
              ? `${snap.server_name} (${snap.address}) · ${snap.clients.length}/${snap.max_clients} Nutzer${snap.has_password ? " · privat" : ""}`
              : "Getrennt"}
          </span>
        )}
        {snap.connected && ping !== null && (
          <span className={ping < 60 ? "ping good" : ping < 150 ? "ping ok" : "ping bad"} title="Verzögerung zum Server">
            {ping} ms
          </span>
        )}
        <span className="grow" />
        {me && (
          <>
            <span className={transmitting ? "tx on" : "tx"}>{transmitting ? "Sendet" : "Still"}</span>
            <LevelMeter db={level} threshold={settings?.transmit_mode === "voice_activation" ? settings.vad_threshold_db : null} />
          </>
        )}
      </footer>

      {menu && <ContextMenu {...menu} onClose={() => setMenu(null)} />}

      <div className="toasts">
        {toasts.map((t) => (
          <div key={t.id} className={`toast ${t.level}`} onClick={() => setToasts((x) => x.filter((y) => y.id !== t.id))}>
            {t.text}
          </div>
        ))}
      </div>

      {dialog?.kind === "connect" && settings && (
        <ConnectDialog
          key={JSON.stringify([dialog.link, dialog.bookmark?.fingerprint])}
          currentConnected={snap.connected}
          link={dialog.link ?? null}
          bookmark={dialog.bookmark}
          settings={settings}
          onSettings={saveSettings}
          onClose={() => setDialog(null)}
          onConnected={(b) => {
            afterConnect(b);
            setDialog(null);
          }}
        />
      )}
      {dialog?.kind === "settings" && settings && (
        <SettingsDialog
          settings={settings}
          level={level}
          connected={snap.connected}
          onSave={saveSettings}
          onClose={() => setDialog(null)}
        />
      )}
      {dialog?.kind === "channel" && (
        <ChannelDialog
          parent={dialog.parent}
          edit={dialog.edit}
          parentName={snap.channels.find((c) => c.id === dialog.parent)?.name}
          groups={snap.groups}
          isDefault={dialog.edit?.id === snap.default_channel}
          onClose={() => setDialog(null)}
          onSubmit={(msg) => run(api.send(msg))}
        />
      )}
      {dialog?.kind === "spacer" && (
        <SpacerDialog
          parent={dialog.parent}
          edit={dialog.edit}
          siblingNames={snap.channels
            .filter((c) => c.parent === dialog.parent && c.id !== dialog.edit?.id)
            .map((c) => c.name)}
          onClose={() => setDialog(null)}
          onSubmit={(msg) => run(api.send(msg))}
        />
      )}
      {dialog?.kind === "prompt" && (
        <PromptDialog
          title={dialog.title}
          label={dialog.label}
          secret={dialog.secret}
          onClose={() => setDialog(null)}
          onOk={dialog.onOk}
        />
      )}
      {dialog?.kind === "instance" && (
        <InstanceDialog
          vservers={vservers}
          settings={instanceSettings}
          createdKey={vserverKey}
          admins={instanceAdmins}
          instanceKey={instanceKey}
          myUid={snap.clients.find((c) => c.id === snap.my_id)?.uid ?? ""}
          host={snap.address.split("/")[0]}
          onSend={(msg) => run(api.send(msg))}
          onClose={() => setDialog(null)}
        />
      )}
      {dialog?.kind === "favorites" && settings && (
        <FavoritesDialog
          settings={settings}
          onSave={saveSettings}
          onConnect={connectBookmark}
          onClose={() => setDialog(null)}
        />
      )}
      {dialog?.kind === "server" && (
        <ServerSettingsDialog
          channels={snap.channels}
          instanceAdmin={snap.instance_admin}
          current={serverSettings}
          onSubmit={(msg) => run(api.send(msg))}
          onClose={() => setDialog(null)}
        />
      )}
      {dialog?.kind === "groups" && (
        <GroupsDialog
          snap={snap}
          keys={keys}
          createdKey={createdKey}
          onSend={(msg) => run(api.send(msg))}
          onClose={() => setDialog(null)}
        />
      )}
      {dialog?.kind === "about" && (
        <AboutDialog onClose={() => setDialog(null)} onLicense={() => setDialog({ kind: "license" })} />
      )}
      {dialog?.kind === "license" && <LicenseDialog onClose={() => setDialog(null)} />}
      {dialog?.kind === "thirdParty" && <ThirdPartyDialog onClose={() => setDialog(null)} />}
      {dialog?.kind === "profile" && settings && (
        <ProfileEditDialog settings={settings} onSave={saveSettings} onClose={() => setDialog(null)} />
      )}
      {dialog?.kind === "viewProfile" && (
        <ProfileViewDialog
          client={dialog.client}
          snap={snap}
          info={profileInfo?.client === dialog.client.id ? profileInfo : null}
          onMessage={openPrivate}
          onClose={() => setDialog(null)}
        />
      )}
      {dialog?.kind === "invite" && (
        <InviteDialog
          snap={snap}
          invites={invites}
          createdToken={createdInvite}
          onSend={(msg) => run(api.send(msg))}
          onClose={() => setDialog(null)}
        />
      )}
      {dialog?.kind === "ban" && (
        <BanDialog client={dialog.client} onSubmit={(msg) => run(api.send(msg))} onClose={() => setDialog(null)} />
      )}
      {dialog?.kind === "banlist" && (
        <BanListDialog
          bans={bans}
          onUnban={(id) => run(api.send({ Unban: { ban: id } }))}
          onClose={() => setDialog(null)}
        />
      )}
      {dialog?.kind === "volume" && settings && (
        <VolumeDialog
          client={dialog.client}
          initial={settings.user_volumes[dialog.client.uid] ?? 1}
          onChange={(v) => {
            run(api.setUserVolume(dialog.client.uid, v));
            setSettings({ ...settings, user_volumes: { ...settings.user_volumes, [dialog.client.uid]: v } });
          }}
          onClose={() => setDialog(null)}
        />
      )}
    </div>
  );
}

export function LevelMeter({ db, threshold }: { db: number; threshold: number | null }) {
  // Map -70..0 dB onto 0..100 %.
  const pct = (v: number) => Math.max(0, Math.min(100, ((v + 70) / 70) * 100));
  return (
    <div className="meter" title={`${db.toFixed(0)} dB`}>
      <div className="meter-fill" style={{ width: `${pct(db)}%` }} />
      {threshold !== null && <div className="meter-threshold" style={{ left: `${pct(threshold)}%` }} />}
    </div>
  );
}

function ToolButton(p: {
  icon: ToolIconName;
  label: string;
  onClick: (e: MouseEvent<HTMLButtonElement>) => void;
  disabled?: boolean;
  tone?: "danger" | "warn" | "warn-filled" | "accent";
  /** Opens a menu: shows a small arrow. */
  dropdown?: boolean;
}) {
  return (
    <button
      className={`icon-btn${p.tone ? ` ${p.tone}` : ""}`}
      title={p.label}
      aria-label={p.label}
      disabled={p.disabled}
      onClick={p.onClick}
    >
      <ToolIcon name={p.icon} />
      {p.dropdown && <ToolIcon name="chevron" size={12} />}
    </button>
  );
}
