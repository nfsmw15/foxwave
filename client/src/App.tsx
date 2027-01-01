import { useCallback, useEffect, useMemo, useRef, useState, type CSSProperties, type MouseEvent } from "react";
import { emit, listen } from "@tauri-apps/api/event";
import {
  api,
  errorText,
  NEW_SERVER,
  subscribe,
  type Bookmark,
  type ConnectionState,
  type TabInfo,
  type InviteLink,
  type UploadProgress,
  type ChannelInfo,
  type ChatEvent,
  type ClientInfo,
  type Notice,
  type Settings,
  type Snapshot,
  type WindowKind,
} from "./api";
import { UpdateBar, useUpdateStatus } from "./Updates";
import { ChannelTree, type DropZone } from "./ChannelTree";
import { Chat, chatKey, mentions, type ChatLine } from "./Chat";
import { ConnectDialog } from "./ConnectDialog";
import { BanDialog, PromptDialog, VolumeDialog } from "./Dialogs";
import { bookmarkFolders, channelLabel, permsIn, SILENT_CHANNEL } from "./api";
import { ContextMenu, type MenuItem } from "./ContextMenu";
import { AvatarView, avatarArrived, iconArrived, iconUploaded, ToolIcon, type ToolIconName } from "./icons";
import { MenuBar, type Menu } from "./MenuBar";
import { ServerTabs } from "./ServerTabs";
import { ProfileViewDialog } from "./Profile";
import { InfoPanel, resolveSelection, type Selection } from "./InfoPanel";
import { Splitter, useInfoShare } from "./Splitter";
import { configureSounds, sounds } from "./sounds";
import { applyAppearance } from "./appearance";
import { channelPath, findChannelByPath } from "./Favorites";
import { appendHistory, loadHistory, updateHistory } from "./history";

const EMPTY: Snapshot = {
  connected: false,
  instance_admin: false,
  address: "",
  fingerprint: "",
  server_name: "",
  description: "",
  max_clients: 0,
  has_password: false,
  channel_files: false,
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
    assign_channel_groups: false,
    delete_messages: false,
    create_temporary_channel: false,
    browse_files: false,
    upload_channel_files: false,
    manage_files: false,
  },
  can_talk_here: true,
  server_version: "",
  channel_groups: [],
  default_channel_group: 3,
  channel_perms: {},
};

type Dialog =
  | { kind: "connect"; link?: InviteLink; bookmark?: { bookmark: Bookmark; fingerprint: string } }
  | { kind: "prompt"; title: string; label: string; secret?: boolean; onOk: (v: string) => void }
  | { kind: "volume"; client: ClientInfo }
  | { kind: "ban"; client: ClientInfo }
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
  /** Picked in the tree; null: the own channel is shown. */
  selection: Selection | null;
  /** Fetched channel descriptions. */
  descriptions: Record<number, { mark: number; text: string }>;
}

const EMPTY_TAB: TabData = {
  snap: EMPTY,
  chats: {},
  unread: {},
  mentioned: new Set(),
  chatTab: "server",
  connection: { state: "disconnected" },
  selection: null,
  descriptions: {},
};

const NO_IMAGES: Record<string, string | null> = {};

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
  const { snap, chats, unread, mentioned, chatTab: tab, connection, selection: picked, descriptions } = tabData[focusedTab] ?? EMPTY_TAB;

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
  const updateStatus = useUpdateStatus();
  const [infoShare, setInfoShare] = useInfoShare();
  /** Loaded images by server address, then file id: one server can't supply another's pictures. */
  const [images, setImages] = useState<Record<string, Record<string, string | null>>>({});
  const [upload, setUpload] = useState<UploadProgress | null>(null);
  const [profileInfo, setProfileInfo] = useState<{ client: number; about: string; connected_secs: number } | null>(
    null,
  );
  /** Address of the user shown in the info panel, for those who may ban. */
  const [address, setAddress] = useState<{ uid: string; ip: string } | null>(null);
  const [ping, setPing] = useState<number | null>(null);
  const prevSnap = useRef<Snapshot>(EMPTY);
  /** Favorite we connected through, and its channel to join once connected. */
  const [activeBookmark, setActiveBookmark] = useState<Bookmark | null>(null);
  const pendingChannel = useRef<string | null>(null);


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

  /** Changes (or with `null` drops) a message wherever the tab shows it,
   * and in the locally stored private chats. */
  const changeLine = (tabId: number, id: number, change: (l: ChatLine) => ChatLine | null) => {
    if (!id) return;
    const t = tabDataRef.current[tabId] ?? EMPTY_TAB;
    for (const [key, lines] of Object.entries(t.chats)) {
      const scope = historyScope(key, t.snap);
      if (scope && t.snap.address && lines.some((l) => l.id === id)) updateHistory(t.snap.address, scope, id, change);
    }
    updateTab(tabId, (tab) => ({
      ...tab,
      chats: Object.fromEntries(
        Object.entries(tab.chats).map(([key, lines]) => [
          key,
          lines.flatMap((l) => {
            if (l.id !== id) return [l];
            const c = change(l);
            return c ? [c] : [];
          }),
        ]),
      ),
    }));
  };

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
      icon: iconArrived,
      iconUploaded,
      connection: (tabId, c) => {
        const prev = (tabDataRef.current[tabId] ?? EMPTY_TAB).connection;
        if (c.state === "reconnecting" && prev.state === "connected") sounds.connectionLost();
        if (c.state === "connected" && prev.state === "reconnecting") sounds.connected();
        updateTab(tabId, (t) => ({ ...t, connection: c }));
        if (tabId === focusedRef.current && c.state !== "connected") setPing(null);
      },
      ping: setPing,
      history: (tabId, { channel, entries }) => {
        const s = (tabDataRef.current[tabId] ?? EMPTY_TAB).snap;
        const myUid = s.clients.find((c) => c.id === s.my_id)?.uid;
        const key = channel === null ? "server" : "channel";
        const lines: ChatLine[] = entries.map((e) => ({
          id: e.id,
          edited: e.edited,
          removed_by: e.removed_by,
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
      messageRemoved: (tabId, { id, removed_by }) =>
        changeLine(tabId, id, (l) => (removed_by === null ? null : { ...l, text: "", attachment: null, removed_by })),
      messageEdited: (tabId, { id, text }) => changeLine(tabId, id, (l) => ({ ...l, text, edited: true })),
      fileImage: (tabId, { id, url }) => {
        const { address } = (tabDataRef.current[tabId] ?? EMPTY_TAB).snap;
        setImages((all) => ({ ...all, [address]: { ...all[address], [id]: url } }));
      },
      uploadProgress: setUpload,
      settings: setSettings,
      avatar: avatarArrived,
      profile: setProfileInfo,
      // Also carries the pages of the user list's window; only our own lookup
      // (the whole uid) finds exactly one.
      knownClients: (k) => {
        const [c] = k.entries;
        if (k.total === 1 && c) setAddress({ uid: c.uid, ip: c.last_ip ?? "" });
      },
      channelDescription: (tabId, { channel, mark, text }) =>
        updateTab(tabId, (t) => ({ ...t, descriptions: { ...t.descriptions, [channel]: { mark, text } } })),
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
    if (!settings) return;
    configureSounds(settings.sounds_enabled, settings.sounds_volume);
    applyAppearance(settings);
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

  const selection = resolveSelection(snap, picked);
  const shownChannel = selection?.kind === "channel" ? snap.channels.find((c) => c.id === selection.id) : undefined;
  const fetched = shownChannel && descriptions[shownChannel.id];
  const description = shownChannel && fetched?.mark === shownChannel.description ? fetched.text : null;
  // Descriptions and profile texts are only fetched for what is looked at.
  const wanted = shownChannel?.description && description === null ? `${shownChannel.id}:${shownChannel.description}` : null;
  useEffect(() => {
    if (wanted) api.send({ GetChannelDescription: { channel: Number(wanted.split(":")[0]) } }).catch(() => {});
  }, [wanted, focusedTab]);
  const shownClient = selection?.kind === "client" ? selection.id : null;
  useEffect(() => {
    if (shownClient !== null) api.send({ GetProfile: { client: shownClient } }).catch(() => {});
  }, [shownClient, focusedTab]);
  const mayBan = snap.perms.ban_clients;
  const shownUid = (mayBan && snap.clients.find((c) => c.id === shownClient)?.uid) || null;
  useEffect(() => {
    if (!shownUid) return;
    // The user list's window must not take the answer for one of its pages.
    emit("client-lookup", shownUid)
      .then(() => api.send({ ListKnownClients: { query: shownUid, offset: 0 } }))
      .catch(() => {});
  }, [shownUid, focusedTab]);

  const run = (p: Promise<unknown>) => p.catch((e) => toast({ level: "error", text: errorText(e) }));

  const joinChannel = (ch: ChannelInfo) => {
    if (!me || me.channel === ch.id) return;
    if (ch.has_password && !snap.perms.join_without_password) {
      setDialog({
        kind: "prompt",
        title: `„${channelLabel(ch.name)}“ betreten`,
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
    // Rights in this channel: server group plus channel group.
    const here = permsIn(snap, ch.id);
    if (snap.channel_files && here.browse_files)
      items.push({ label: "Dateien …", action: () => openWindow("files", { channel: ch.id }) });
    if (here.create_channel || here.create_temporary_channel)
      items.push({ label: "Unterkanal erstellen …", action: () => openWindow("channel", { parent: ch.id }) });
    if (here.edit_channel)
      items.push(
        { label: "Beschreibung …", action: () => openWindow("description", { channel: ch.id }) },
        { label: "Bearbeiten …", action: () => openWindow("channel", { parent: ch.parent, edit: ch.id }) },
      );
    if (here.delete_channel)
      items.push({
        label: "Löschen",
        danger: true,
        action: () => run(api.send({ DeleteChannel: { channel: ch.id } })),
      });
    if (items.length) setMenu({ x, y, items });
  };

  /** A channel dropped in the tree: before/after `target`, into it, or to the top level. */
  const moveChannel = (channel: number, target: ChannelInfo | null, zone: DropZone) => {
    if (target?.id === channel) return;
    // Never into itself or one of its own subchannels.
    for (let c: ChannelInfo | undefined = target ?? undefined, guard = 0; c && guard < 64; guard++) {
      if (c.id === channel) return;
      c = snap.channels.find((x) => x.id === c!.parent);
    }
    const siblings = (parent: number | null) =>
      snap.channels
        .filter((c) => c.parent === parent && c.id !== channel)
        .sort((a, b) => a.order - b.order || a.name.localeCompare(b.name));
    let parent: number | null;
    let after: number | null;
    if (!target) {
      parent = null;
      after = siblings(null).at(-1)?.id ?? null;
    } else if (zone === "into") {
      parent = target.id;
      after = siblings(target.id).at(-1)?.id ?? null;
    } else {
      parent = target.parent;
      const list = siblings(parent);
      const pos = list.findIndex((c) => c.id === target.id);
      after = zone === "after" ? target.id : pos > 0 ? list[pos - 1].id : null;
    }
    run(api.send({ MoveChannel: { channel, parent, after } }));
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
      items.push({ label: "Mein Profil bearbeiten …", action: () => openWindow("profile") });
      if (c.talk_request !== null)
        items.push({ label: "Wortmeldung zurückziehen", action: () => run(api.send({ RequestTalk: { message: null } })) });
      else if (!snap.can_talk_here && !inSilentChannel) items.push({ label: "Ums Wort bitten …", action: requestTalk });
    }
    const there = permsIn(snap, c.channel);
    if (there.grant_talk) {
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
    if (!self && me && c.channel !== me.channel && there.move_clients && permsIn(snap, me.channel).move_clients)
      items.push({
        label: "In meinen Kanal holen",
        action: () => run(api.send({ MoveClient: { client: c.id, channel: me.channel } })),
      });
    if (!self && there.kick_clients && c.channel !== snap.default_channel)
      items.push({
        label: "Aus dem Kanal werfen …",
        action: () =>
          setDialog({
            kind: "prompt",
            title: `${c.nickname} aus dem Kanal werfen`,
            label: "Grund (optional)",
            onOk: (reason) => run(api.send({ KickFromChannel: { client: c.id, reason } })),
          }),
      });
    if (there.assign_channel_groups)
      for (const g of snap.channel_groups)
        items.push({
          label: `Kanalgruppe: ${g.name}`,
          disabled: c.channel_group === g.id,
          action: () => run(api.send({ SetChannelGroup: { channel: c.channel, uid: c.uid, group: g.id } })),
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

  // Larger dialogs open in their own window and load their data there.
  const openWindow = (kind: WindowKind, params?: unknown) => run(api.openWindow(kind, params));
  const openServerSettings = () => openWindow("server");
  const openBanList = () => openWindow("banlist");
  const openGroups = () => openWindow("groups");
  const openInvite = () => openWindow("invite");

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
  const serverItems = (createFirst = false): MenuItem[] => {
    const items: MenuItem[] = [{ label: "Einladen …", action: openInvite }];
    const create: MenuItem[] =
      snap.perms.create_channel || snap.perms.create_temporary_channel
        ? [{ label: "Kanal erstellen …", action: () => openWindow("channel", { parent: null }) }]
        : [];
    if (createFirst && create.length) items.unshift(...create, { separator: true });
    if (snap.instance_admin)
      items.push({
        label: "Instanz verwalten …",
        action: () => openWindow("instance"),
      });
    if (snap.perms.edit_server) items.push({ label: "Server bearbeiten …", action: openServerSettings });
    if (!createFirst) items.push(...create);
    // Also for channel admins: they see the rights of their channels there.
    const channelRights = Object.values(snap.channel_perms ?? {}).some((x) => x.assign_channel_groups);
    if (snap.perms.manage_groups || snap.perms.assign_groups || channelRights)
      items.push({ label: "Gruppen & Rechte …", action: openGroups });
    if (snap.perms.assign_groups) items.push({ label: "Berechtigungsschlüssel …", action: () => openWindow("keys") });
    if (snap.perms.assign_groups || snap.perms.ban_clients)
      items.push({ label: "Nutzerliste …", action: () => openWindow("clients") });
    if (snap.perms.ban_clients) items.push({ label: "Bannliste …", action: openBanList });
    return items;
  };

  /** On the free space below the channels creating one comes first. */
  const serverMenu = (x: number, y: number, createFirst = false) => {
    const items = serverItems(createFirst);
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
      // A connected tab stays and the favorite opens next to it, unless the
      // settings say favorites replace the current server.
      const newTab = snap.connected && (settings?.favorites_new_tab ?? true);
      await api.connect(b.address, b.nickname, b.password ?? null, null, newTab, b.identity ?? null);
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

  // The favorites window asks us to connect (connecting may need dialogs here).
  const connectBookmarkRef = useRef(connectBookmark);
  connectBookmarkRef.current = connectBookmark;
  useEffect(() => {
    let off: (() => void) | undefined;
    let cancelled = false;
    listen<Bookmark>("connect-bookmark", (e) => connectBookmarkRef.current(e.payload)).then((u) =>
      cancelled ? u() : (off = u),
    );
    return () => {
      cancelled = true;
      off?.();
    };
  }, []);

  const afterConnect = (b: Bookmark | null) => {
    setChats({});
    setUnread({});
    openTab("server");
    setActiveBookmark(b);
    pendingChannel.current = b?.default_channel || null;
  };

  /** Favorites for a menu: folders become title lines. */
  const favoriteItems = (): MenuItem[] =>
    bookmarkFolders(settings?.bookmarks ?? [], settings?.bookmark_folders ?? []).flatMap((g) => [
      ...(g.folder !== null ? [{ header: `📁 ${g.folder}` } as MenuItem] : []),
      ...g.items.map(({ b }) => ({ label: b.name || b.address, action: () => connectBookmark(b) })),
    ]);

  const favoritesMenu = (x: number, y: number) => {
    const items = favoriteItems();
    if (items.length) items.push({ separator: true });
    items.push({ label: "Favoriten verwalten …", action: () => openWindow("favorites") });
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
    const existing = settings.bookmarks.find((b) => b.address === snap.address);
    if (existing) {
      // Adding it again would lose its folder, password and default channel.
      toast({ level: "info", text: `Der Server ist schon als „${existing.name || existing.address}“ in den Favoriten` });
      return;
    }
    const name = snap.server_name || snap.address;
    run(
      saveSettings({
        ...settings,
        bookmarks: [
          ...settings.bookmarks,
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
        ...favoriteItems(),
        ...((settings?.bookmarks.length ?? 0) > 0 ? [{ separator: true } as const] : []),
        { label: "Aktuellen Server hinzufügen", disabled: !snap.connected, action: bookmarkCurrent },
        { label: "Favoriten verwalten …", action: () => openWindow("favorites") },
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
        { label: "Profil bearbeiten …", action: () => openWindow("profile") },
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
      items: [{ label: "Einstellungen …", action: () => openWindow("settings") }],
    },
    {
      label: "Hilfe",
      items: [
        { label: "Lizenz (AGPL-3.0) …", action: () => openWindow("license") },
        { label: "Drittanbieter-Lizenzen …", action: () => openWindow("thirdparty") },
        { separator: true },
        { label: "Nach Updates suchen …", action: () => openWindow("update") },
        { label: "Über Foxwave …", action: () => openWindow("about") },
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
            {(snap.perms.create_channel || snap.perms.create_temporary_channel) && (
              <ToolButton icon="channelAdd" label="Kanal erstellen …" onClick={() => openWindow("channel", { parent: null })} />
            )}
            <ToolButton icon="invite" label="Einladen …" onClick={openInvite} />
          </>
        )}
        <span className="grow" />
        <button className="icon-btn profile-btn" title="Mein Profil" aria-label="Mein Profil" onClick={() => openWindow("profile")}>
          <AvatarView id={me?.avatar ?? null} name={settings?.nickname || "?"} size={22} />
        </button>
        <ToolButton icon="settings" label="Einstellungen" onClick={() => openWindow("settings")} />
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
      <main
        className={`main${settings?.chat_layout === "bottom" ? " chat-bottom" : ""}${snap.connected ? "" : " no-info"}`}
        style={{ "--info-share": `${infoShare * 100}%` } as CSSProperties}
      >
        <section className="tree-pane">
          {snap.connected ? (
            <ChannelTree
              snap={snap}
              speaking={speaking}
              selected={selection}
              onSelect={(s) => updateFocused((t) => ({ ...t, selection: s }))}
              onJoin={joinChannel}
              onChannelMenu={channelMenu}
              onClientMenu={clientMenu}
              onServerMenu={serverMenu}
              onEmptyMenu={(x, y) => serverMenu(x, y, true)}
              onMove={moveClient}
              groupName={groupName}
              localMutes={settings?.local_mutes ?? []}
              groupTalkPower={(id) => snap.groups.find((g) => g.id === id)?.talk_power ?? 0}
              groupFull={(id) => snap.groups.find((g) => g.id === id)?.full ?? false}
              onClientOpen={openProfile}
              onMoveChannel={moveChannel}
            />
          ) : (
            <div className="empty">Nicht verbunden</div>
          )}
        </section>
        {snap.connected && (
          <>
            <section className="info-pane">
              <InfoPanel
                snap={snap}
                selection={selection}
                description={description}
                profile={profileInfo}
                address={shownUid && address?.uid === shownUid ? address.ip : null}
                onJoin={joinChannel}
                onFiles={(ch) => openWindow("files", { channel: ch.id })}
                onEdit={(ch) => openWindow("channel", { parent: ch.parent, edit: ch.id })}
                onDescribe={(ch) => openWindow("description", { channel: ch.id })}
                onMessage={openPrivate}
                onEditProfile={() => openWindow("profile")}
              />
            </section>
            <Splitter onChange={setInfoShare} />
          </>
        )}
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
            images={images[snap.address] ?? NO_IMAGES}
            upload={upload}
            onError={(e) => toast({ level: "error", text: e })}
          />
        </section>
      </main>

      <UpdateBar
        status={updateStatus}
        server={
          snap.connected && snap.instance_admin
            ? { address: snap.address, name: snap.server_name, version: snap.server_version }
            : null
        }
      />
      <footer className="statusbar">
        <span className={snap.connected ? "dot online" : connection.state === "reconnecting" ? "dot waiting" : "dot"} />
        {connection.state === "reconnecting" && !snap.connected ? (
          <>
            <ReconnectCountdown
              key={connection.attempt}
              delaySecs={connection.delay_secs}
              attempt={connection.attempt}
            />
            <button className="small primary" onClick={() => run(api.reconnectNow())}>
              Jetzt verbinden
            </button>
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
          newTabDefault={dialog.bookmark ? (settings?.favorites_new_tab ?? true) : true}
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
      {dialog?.kind === "prompt" && (
        <PromptDialog
          title={dialog.title}
          label={dialog.label}
          secret={dialog.secret}
          onClose={() => setDialog(null)}
          onOk={dialog.onOk}
        />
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
      {dialog?.kind === "ban" && (
        <BanDialog client={dialog.client} onSubmit={(msg) => run(api.send(msg))} onClose={() => setDialog(null)} />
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

/** "Server nicht erreichbar, nächster Versuch in 12 s" — counts down live. */
function ReconnectCountdown(p: { delaySecs: number; attempt: number }) {
  const [left, setLeft] = useState(p.delaySecs);
  useEffect(() => {
    const started = Date.now();
    const t = setInterval(() => setLeft(Math.max(0, p.delaySecs - Math.floor((Date.now() - started) / 1000))), 250);
    return () => clearInterval(t);
  }, [p.delaySecs]);
  return (
    <span>
      Server nicht erreichbar –{" "}
      {left > 0 ? `nächster Versuch in ${left} s` : "verbinde …"} (Versuch {p.attempt})
    </span>
  );
}
