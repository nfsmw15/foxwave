// A dialog in its own window. It loads what it needs from the client core,
// listens to the same events as the main window and sends its own requests.
import { useEffect, useState } from "react";
import { emit, listen } from "@tauri-apps/api/event";
import {
  api,
  channelLabel,
  errorText,
  type BanInfo,
  type ChannelInfo,
  type ChannelLifetime,
  type Bookmark,
  type ChannelGroupMember,
  type ChannelFilesEvent,
  type TransferView,
  type ClientMsg,
  type GroupMember,
  type KnownClient,
  permsIn,
  type InstanceAdminInfo,
  type InstanceSettings,
  type InviteInfo,
  type PrivilegeKeyInfo,
  type ServerSettings,
  type Settings,
  type Snapshot,
  type VServerInfo,
  type WindowKind,
  subscribe,
} from "./api";
import { BanListDialog, ChannelDialog, InWindow, ServerSettingsDialog } from "./Dialogs";
import { SettingsDialog } from "./SettingsDialog";
import { ProfileEditDialog } from "./Profile";
import { FavoritesDialog } from "./Favorites";
import { AboutDialog, LicenseDialog, ThirdPartyDialog } from "./About";
import { GroupsDialog, KeysDialog } from "./Groups";
import { KnownClientsDialog } from "./KnownClients";
import { ChannelMembers } from "./ChannelMembers";
import { InstanceDialog } from "./Instance";
import { InviteDialog } from "./Invite";
import { FilesDialog } from "./Files";
import { DescriptionDialog } from "./Description";
import { UpdateDialog } from "./Updates";
import { avatarArrived, iconArrived, iconUploaded } from "./icons";
import { applyAppearance } from "./appearance";

/** Which dialog this window shows, from its URL (`#window=kind&p=…`). */
export function windowRoute(): { kind: WindowKind; params: Record<string, unknown> } | null {
  const hash = new URLSearchParams(location.hash.slice(1));
  const kind = hash.get("window") as WindowKind | null;
  if (!kind) return null;
  let params: Record<string, unknown> = {};
  try {
    params = JSON.parse(hash.get("p") || "{}") ?? {};
  } catch {
    params = {};
  }
  return { kind, params };
}

/** Kinds a new or edited channel may be: CREATE_CHANNEL allows all,
 * CREATE_TEMPORARY_CHANNEL only temporary ones (within a channel the app
 * already worked out what may be created below it); none may outlive the
 * parent, and the default channel stays permanent. */
function channelLifetimes(snap: Snapshot, parent: number | null, edit: ChannelInfo | undefined): ChannelLifetime[] {
  const order: ChannelLifetime[] = ["Temporary", "SemiPermanent", "Permanent"];
  const here = parent === null ? snap.perms : permsIn(snap, parent);
  const parentKind = snap.channels.find((c) => c.id === parent)?.lifetime ?? "Permanent";
  const longest = order.indexOf(parentKind);
  const allowed = order.filter(
    (l, i) => i <= longest && (here.create_channel || (l === "Temporary" && here.create_temporary_channel)),
  );
  if (edit?.id === snap.default_channel) return ["Permanent"];
  if (edit && !allowed.includes(edit.lifetime)) allowed.push(edit.lifetime);
  return order.filter((l) => allowed.includes(l)).reverse();
}

/** Requests a dialog sends when it opens; the replies arrive as events. */
const INITIAL_REQUESTS: Partial<Record<WindowKind, ClientMsg[]>> = {
  server: ["GetServerSettings"],
  banlist: ["ListBans"],
  instance: ["ListVServers"],
};

export function DialogWindow({ kind, params }: { kind: WindowKind; params: Record<string, unknown> }) {
  const [settings, setSettings] = useState<Settings | null>(null);
  const [snap, setSnap] = useState<Snapshot | null>(null);
  const [focused, setFocused] = useState<number | null>(null);
  const [level, setLevel] = useState(-100);
  const [error, setError] = useState<string | null>(null);
  const [bans, setBans] = useState<BanInfo[] | null>(null);
  const [serverSettings, setServerSettings] = useState<ServerSettings | null>(null);
  const [keys, setKeys] = useState<PrivilegeKeyInfo[] | null>(null);
  const [members, setMembers] = useState<{ group: number; list: GroupMember[] } | null>(null);
  const [known, setKnown] = useState<{ total: number; entries: KnownClient[] } | null>(null);
  const [channelMembers, setChannelMembers] = useState<{ channel: number; list: ChannelGroupMember[] } | null>(null);
  const [files, setFiles] = useState<ChannelFilesEvent | null>(null);
  const [description, setDescription] = useState<string | null>(null);
  const [transfers, setTransfers] = useState<TransferView[]>([]);
  const [createdKey, setCreatedKey] = useState<string | null>(null);
  const [invites, setInvites] = useState<InviteInfo[] | null>(null);
  const [createdInvite, setCreatedInvite] = useState<string | null>(null);
  const [vservers, setVservers] = useState<VServerInfo[] | null>(null);
  const [instanceSettings, setInstanceSettings] = useState<InstanceSettings | null>(null);
  const [instanceAdmins, setInstanceAdmins] = useState<InstanceAdminInfo[]>([]);
  const [vserverKey, setVserverKey] = useState<{ id: number; key: string } | null>(null);
  const [instanceKey, setInstanceKey] = useState<string | null>(null);

  const close = () => {
    api.closeWindow().catch(() => window.close());
  };
  const send = (msg: ClientMsg) => api.send(msg).catch((e) => setError(errorText(e)));

  useEffect(() => {
    document.body.classList.add("dialog-window");
    let off: (() => void) | undefined;
    let cancelled = false;
    let tab: number | null = null;
    /** Users the main window just asked about, and when. */
    const lookups = new Map<string, number>();
    const offLookup = listen<string>("client-lookup", (e) => lookups.set(e.payload, Date.now()));
    subscribe({
      settings: setSettings,
      tabs: (ev) => {
        tab = ev.focused;
        setFocused(ev.focused);
      },
      snapshot: (t, s) => t === tab && setSnap(s),
      level: setLevel,
      notice: (n) => n.level === "error" && setError(n.text),
      banlist: setBans,
      serverSettings: setServerSettings,
      keys: setKeys,
      groupMembers: (m) => setMembers({ group: m.group, list: m.members }),
      // Page 0 starts a new list, later pages are appended.
      knownClients: (k) => {
        // The main window looks up single users; that is not our list.
        const asked = k.total === 1 && k.entries[0] && lookups.get(k.entries[0].uid);
        if (asked) {
          lookups.delete(k.entries[0].uid);
          if (Date.now() - asked < 5000) return;
        }
        setKnown((old) => ({
          total: k.total,
          entries: k.offset === 0 || !old ? k.entries : [...old.entries, ...k.entries],
        }));
      },
      channelGroupMembers: (m) => setChannelMembers({ channel: m.channel, list: m.members }),
      channelFiles: (t, f) => t === tab && f.channel === params.channel && setFiles(f),
      channelDescription: (t, d) => t === tab && d.channel === params.channel && setDescription(d.text),
      // Someone changed something: fetch the list again.
      channelFilesChanged: (t, channel) =>
        t === tab && channel === params.channel && api.send({ ListChannelFiles: { channel } }).catch(() => {}),
      transfers: setTransfers,
      keyCreated: setCreatedKey,
      invites: setInvites,
      inviteCreated: setCreatedInvite,
      vservers: (v) => {
        setVservers(v.vservers);
        setInstanceSettings(v.settings);
        setInstanceAdmins(v.admins);
      },
      vserverKey: setVserverKey,
      instanceKey: setInstanceKey,
      icon: iconArrived,
      iconUploaded,
      avatar: avatarArrived,
    }).then((u) => (cancelled ? u() : (off = u)));
    api
      .bootstrap()
      .then((b) => {
        tab = b.tabs.focused;
        setFocused(b.tabs.focused);
        setSettings(b.settings);
        setSnap(b.snapshot);
        for (const msg of INITIAL_REQUESTS[kind] ?? []) api.send(msg).catch((e) => setError(errorText(e)));
        if (kind === "keys") api.send("ListPrivilegeKeys").catch((e) => setError(errorText(e)));
        if (kind === "channel" && typeof params.edit === "number") {
          const here = permsIn(b.snapshot, params.edit);
          if (here.assign_channel_groups || here.edit_channel)
            api.send({ ListChannelGroupMembers: { channel: params.edit } }).catch(() => {});
        }
        if (kind === "description" && typeof params.channel === "number")
          api.send({ GetChannelDescription: { channel: params.channel } }).catch((e) => setError(errorText(e)));
        if (kind === "invite" && b.snapshot.has_password && b.snapshot.perms.create_invites)
          api.send("ListInvites").catch(() => {});
        if (kind === "files" && typeof params.channel === "number") {
          api.send({ ListChannelFiles: { channel: params.channel } }).catch((e) => setError(errorText(e)));
          api.transfersList().then(setTransfers, () => {});
        }
      })
      .catch((e) => setError(errorText(e)));
    return () => {
      cancelled = true;
      off?.();
      offLookup.then((u) => u());
    };
  }, [kind]);

  // The window starts hidden and appears once its content can be shown,
  // like any other program's dialog (with a fallback if loading fails).
  const ready = !!settings && !!snap && focused !== null && (kind !== "server" || !!serverSettings);
  useEffect(() => {
    if (ready || error) api.showWindow().catch(() => {});
  }, [ready, error]);
  useEffect(() => {
    const t = setTimeout(() => api.showWindow().catch(() => {}), 2000);
    return () => clearTimeout(t);
  }, []);

  useEffect(() => {
    if (settings) applyAppearance(settings);
  }, [settings]);

  const saveSettings = async (s: Settings) => {
    await api.saveSettings(s);
    setSettings(s);
  };

  if (!settings || !snap || focused === null) return <p className="hint window-loading">Lade …</p>;

  const content = (() => {
    switch (kind) {
      case "settings":
        return <SettingsDialog settings={settings} level={level} connected={snap.connected} onSave={saveSettings} onClose={close} />;
      case "profile":
        return <ProfileEditDialog settings={settings} onSave={saveSettings} onClose={close} />;
      case "favorites":
        return (
          <FavoritesDialog
            settings={settings}
            onSave={saveSettings}
            // Connecting is the main window's job (dialogs for new servers etc.).
            onConnect={(b: Bookmark) => emit("connect-bookmark", b).then(close)}
            onClose={close}
          />
        );
      case "license":
        return <LicenseDialog onClose={close} />;
      case "thirdparty":
        return <ThirdPartyDialog onClose={close} />;
      case "about":
        return (
          <AboutDialog
            onClose={close}
            onLicense={() => api.openWindow("license")}
            server={snap.connected ? { name: snap.server_name, version: snap.server_version } : null}
          />
        );
      case "update":
        return <UpdateDialog connected={snap.connected} onClose={close} />;
      case "channel": {
        const editId = typeof params.edit === "number" ? params.edit : null;
        const parent = typeof params.parent === "number" ? params.parent : null;
        const edit = editId === null ? undefined : snap.channels.find((c) => c.id === editId);
        if (editId !== null && !edit) return <p className="hint">Der Kanal existiert nicht mehr.</p>;
        return (
          <ChannelDialog
            parent={parent}
            edit={edit}
            parentName={(() => {
              const name = snap.channels.find((c) => c.id === parent)?.name;
              return name ? channelLabel(name) : undefined;
            })()}
            groups={snap.groups}
            isDefault={edit?.id === snap.default_channel}
            siblingNames={snap.channels
              .filter((c) => c.parent === (edit ? edit.parent : parent) && c.id !== editId)
              .map((c) => c.name)}
            extra={
              edit && (permsIn(snap, edit.id).assign_channel_groups || permsIn(snap, edit.id).edit_channel) ? (
                <ChannelMembers
                  snap={snap}
                  channel={edit.id}
                  members={channelMembers?.channel === edit.id ? channelMembers.list : null}
                  onSend={send}
                />
              ) : undefined
            }
            lifetimes={channelLifetimes(snap, parent, edit)}
            onSubmit={send}
            onClose={close}
          />
        );
      }
      case "description": {
        const channel = snap.channels.find((c) => c.id === params.channel);
        if (!channel) return <p className="hint">Der Kanal existiert nicht mehr.</p>;
        return (
          <DescriptionDialog
            channel={channel}
            text={description}
            onSave={(text) => send({ SetChannelDescription: { channel: channel.id, text } })}
            onClose={close}
          />
        );
      }
      case "server":
        return serverSettings ? (
          <ServerSettingsDialog
            channels={snap.channels}
            instanceAdmin={snap.instance_admin}
            current={serverSettings}
            onSubmit={send}
            onClose={close}
          />
        ) : (
          <p className="hint window-loading">Lade …</p>
        );
      case "groups":
        return (
          <GroupsDialog snap={snap} members={members} channelMembers={channelMembers} onSend={send} onClose={close} />
        );
      case "clients":
        return (
          <KnownClientsDialog
            snap={snap}
            data={known}
            onSearch={(query, offset) => send({ ListKnownClients: { query, offset } })}
            onSend={send}
            onClose={close}
          />
        );
      case "keys":
        return <KeysDialog snap={snap} keys={keys} createdKey={createdKey} onSend={send} onClose={close} />;
      case "banlist":
        return <BanListDialog bans={bans} onUnban={(id) => send({ Unban: { ban: id } })} onClose={close} />;
      case "instance":
        return (
          <InstanceDialog
            vservers={vservers}
            settings={instanceSettings}
            createdKey={vserverKey}
            admins={instanceAdmins}
            instanceKey={instanceKey}
            myUid={snap.clients.find((c) => c.id === snap.my_id)?.uid ?? ""}
            host={snap.address.split("/")[0]}
            onSend={send}
            onClose={close}
          />
        );
      case "files":
        return typeof params.channel === "number" ? (
          <FilesDialog snap={snap} channel={params.channel} data={files} transfers={transfers} onSend={send} onClose={close} />
        ) : null;
      case "invite":
        return <InviteDialog snap={snap} invites={invites} createdToken={createdInvite} onSend={send} onClose={close} />;
    }
  })();

  return (
    <InWindow.Provider value={true}>
      {content}
      {error && (
        <p className="error window-error" onClick={() => setError(null)}>
          {error}
        </p>
      )}
    </InWindow.Provider>
  );
}
