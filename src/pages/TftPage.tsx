import { useEffect, useMemo, useState } from "react";
import { AlertTriangle, Check, Eye, EyeOff, RefreshCw } from "lucide-react";
import {
  api,
  errText,
  on,
  type Settings,
  type TftAccount,
  type TftGame,
  type TftMeta,
  type TftNamed,
  type TftStatic,
} from "../lib/api";
import { Button, Field, Segmented, Spinner } from "../components/ui";
import { when } from "../lib/format";
import { plural, t } from "../lib/i18n";

type Tab = "comps" | "items" | "units" | "review";

/** Riot servers that have their own API host (国服 / WeGame has none) */
const PLATFORMS: { value: string; zh: string; en: string }[] = [
  { value: "na1", zh: "北美", en: "North America" },
  { value: "euw1", zh: "欧洲西", en: "EU West" },
  { value: "eun1", zh: "欧洲北/东", en: "EU Nordic & East" },
  { value: "kr", zh: "韩国", en: "Korea" },
  { value: "jp1", zh: "日本", en: "Japan" },
  { value: "oc1", zh: "大洋洲", en: "Oceania" },
  { value: "sg2", zh: "东南亚", en: "Southeast Asia" },
  { value: "tw2", zh: "台湾", en: "Taiwan" },
  { value: "vn2", zh: "越南", en: "Vietnam" },
  { value: "br1", zh: "巴西", en: "Brazil" },
  { value: "la1", zh: "拉美北", en: "LAN" },
  { value: "la2", zh: "拉美南", en: "LAS" },
  { value: "tr1", zh: "土耳其", en: "Turkey" },
  { value: "me1", zh: "中东", en: "Middle East" },
];

const QUEUES: Record<number, [string, string]> = {
  1100: ["排位", "Ranked"],
  1090: ["匹配", "Normal"],
  1160: ["双人作战", "Double Up"],
  1130: ["狂暴模式", "Hyper Roll"],
  1170: ["快速模式", "Fortune's Favor"],
};

const pct = (x: number) => `${Math.round(x * 100)}%`;

/** look-ups by api name, falling back to a readable id */
function useLookup(data: TftStatic | null) {
  return useMemo(() => {
    const champ = new Map(data?.champions.map((c) => [c.id, c]) ?? []);
    const trait = new Map(data?.traits.map((x) => [x.id, x]) ?? []);
    const plain = (id: string) =>
      id
        .replace(/^TFT\d*_(Item_|Augment_)?/, "")
        .replace(/EmblemItem$/, " Emblem")
        .replace(/([a-z])([A-Z])/g, "$1 $2");
    return {
      champ: (id: string) => champ.get(id) ?? { id, name: plain(id), cost: 0, traits: [], icon: "", ability: { name: "", desc: "" } },
      trait: (id: string) => trait.get(id) ?? { id, name: plain(id), desc: "", icon: "", breakpoints: [] },
      item: (id: string): TftNamed => data?.items[id] ?? { name: plain(id), icon: "" },
      augment: (id: string): TftNamed => data?.augments[id] ?? { name: plain(id), icon: "" },
    };
  }, [data]);
}
type Lookup = ReturnType<typeof useLookup>;

function Icon(props: { src: string; title: string; size?: number; className?: string }) {
  const [broken, setBroken] = useState(false);
  const size = props.size ?? 28;
  if (!props.src || broken) {
    return (
      <span className={"tft-icon tft-icon-text " + (props.className ?? "")} style={{ width: size, height: size }} title={props.title}>
        {props.title.slice(0, 2)}
      </span>
    );
  }
  return (
    <img
      className={"tft-icon " + (props.className ?? "")}
      src={props.src}
      alt=""
      title={props.title}
      width={size}
      height={size}
      loading="lazy"
      onError={() => setBroken(true)}
    />
  );
}

function Unit(props: { L: Lookup; id: string; items?: string[]; tier?: number; size?: number; onClick?: () => void; on?: boolean }) {
  const c = props.L.champ(props.id);
  const size = props.size ?? 44;
  return (
    <div className={"tft-unit" + (props.on ? " is-on" : "")} onClick={props.onClick} role={props.onClick ? "button" : undefined}>
      {props.tier ? <span className="tft-stars">{"★".repeat(props.tier)}</span> : null}
      <Icon src={c.icon} title={c.name} size={size} className={`tft-cost-${c.cost}`} />
      <span className="tft-unit-name">{c.name}</span>
      {props.items && props.items.length > 0 && (
        <span className="tft-unit-items">
          {props.items.map((it, n) => (
            <Icon key={n} src={props.L.item(it).icon} title={props.L.item(it).name} size={Math.round(size / 2.6)} />
          ))}
        </span>
      )}
    </div>
  );
}

function TraitChip(props: { L: Lookup; id: string; units?: number; style?: number }) {
  const tr = props.L.trait(props.id);
  return (
    <span className={`tft-trait tft-style-${props.style ?? 0}`} title={tr.desc}>
      <Icon src={tr.icon} title={tr.name} size={16} />
      {props.units != null && <b>{props.units}</b>} {tr.name}
    </span>
  );
}

function Stat(props: { label: string; value: string }) {
  return (
    <span className="tft-stat">
      <span>{props.label}</span>
      <b>{props.value}</b>
    </span>
  );
}

// ---------------------------------------------------------------------------

function AccountForm(props: { settings: Settings; onSaved: (s: Settings) => void; onDone?: () => void }) {
  const [a, setA] = useState<TftAccount>(props.settings.tft ?? { riotId: "", apiKey: "", platform: "na1" });
  const [show, setShow] = useState(false);
  const [state, setState] = useState<{ busy: boolean; ok?: string; err?: string }>({ busy: false });
  const save = async () => {
    setState({ busy: true });
    try {
      const r = await api.verifyTft(a.riotId, a.apiKey, a.platform);
      const next = { ...props.settings, tft: a };
      await api.saveSettings(next);
      props.onSaved(next);
      setState({
        busy: false,
        ok: t(`已保存，最近 ${r.recentMatches} 局可读取`, `Saved. ${r.recentMatches} recent ${plural(r.recentMatches, "game", "games")} available`),
      });
      props.onDone?.();
    } catch (e) {
      setState({ busy: false, err: errText(e) });
    }
  };
  return (
    <div className="stack">
      <ol className="howto">
        <li>
          {t("在", "Get a key at")}{" "}
          <button type="button" className="link" onClick={() => api.openUrl("https://developer.riotgames.com/")}>
            developer.riotgames.com
          </button>
          {t(" 登录后复制 API Key（开发者 Key 每 24 小时要重新生成一次）", " (development keys must be regenerated every 24 hours)")}
        </li>
        <li>{t("填上你的 Riot ID 和服务器。国服（WeGame）不在 Riot API 里，读不到", "Enter your Riot ID and server. The Chinese (WeGame) servers aren't in Riot's API")}</li>
      </ol>
      <div className="grid-2">
        <Field label="Riot ID" hint={t("名字#标签", "name#tag")}>
          <input className="input" value={a.riotId} placeholder="Jason#NA1" onChange={(e) => setA({ ...a, riotId: e.target.value })} />
        </Field>
        <Field label={t("服务器", "Server")}>
          <select className="select" value={a.platform} onChange={(e) => setA({ ...a, platform: e.target.value })}>
            {PLATFORMS.map((p) => (
              <option key={p.value} value={p.value}>
                {t(p.zh, p.en)}
              </option>
            ))}
          </select>
        </Field>
      </div>
      <Field label="Riot API Key">
        <div className="input-row">
          <input
            className="input mono"
            type={show ? "text" : "password"}
            value={a.apiKey}
            placeholder="RGAPI-…"
            onChange={(e) => setA({ ...a, apiKey: e.target.value.trim() })}
          />
          <Button kind="ghost" small onClick={() => setShow(!show)} title={show ? t("隐藏", "Hide") : t("显示", "Show")}>
            {show ? <EyeOff size={16} /> : <Eye size={16} />}
          </Button>
          <Button kind="primary" small onClick={save} disabled={state.busy || !a.riotId.includes("#") || !a.apiKey}>
            {state.busy ? <Spinner /> : t("验证并保存", "Verify & save")}
          </Button>
        </div>
      </Field>
      {state.ok && (
        <p className="ok-text">
          <Check size={14} /> {state.ok}
        </p>
      )}
      {state.err && (
        <p className="warn-text">
          <AlertTriangle size={14} /> {state.err}
        </p>
      )}
    </div>
  );
}

// ---------------------------------------------------------------------------

function useMeta() {
  const [meta, setMeta] = useState<TftMeta | null>(null);
  const [busy, setBusy] = useState(false);
  const [progress, setProgress] = useState<[number, number] | null>(null);
  const [err, setErr] = useState<string | null>(null);
  useEffect(() => {
    api.tftMeta(false).then(setMeta).catch(() => {});
    return on<[number, number]>("tft-progress", setProgress);
  }, []);
  const refresh = async () => {
    setBusy(true);
    setErr(null);
    setProgress(null);
    try {
      setMeta(await api.tftMeta(true));
    } catch (e) {
      setErr(errText(e));
    }
    setBusy(false);
  };
  return { meta, busy, progress, err, refresh };
}
type MetaState = ReturnType<typeof useMeta>;

function MetaBar(props: { m: MetaState; hasKey: boolean; openAccount: () => void }) {
  const { meta, busy, progress, err, refresh } = props.m;
  const region = PLATFORMS.find((p) => p.value === meta?.platform);
  return (
    <div className="tft-metabar">
      <span className="muted small">
        {meta
          ? t(
              `数据来自${region ? region.zh : meta.platform}服最高分段最近 ${meta.matches} 场排位 · ${when(meta.updatedAt)}更新`,
              `From ${meta.matches} recent ranked games of the top players on ${region ? region.en : meta.platform} · updated ${when(meta.updatedAt)}`,
            )
          : t("还没有数据：用你的 Riot API Key 读取高分段最近的排位对局来统计", "No data yet: your Riot API key reads top players' recent ranked games to build it")}
      </span>
      {props.hasKey ? (
        <Button kind={meta ? "ghost" : "primary"} small onClick={refresh} disabled={busy}>
          {busy ? <Spinner /> : <RefreshCw size={14} />}
          {busy
            ? progress
              ? t(` 读取中 ${Math.round((progress[0] / Math.max(1, progress[1])) * 100)}%`, ` Reading ${Math.round((progress[0] / Math.max(1, progress[1])) * 100)}%`)
              : t(" 读取中…", " Reading…")
            : meta
              ? t(" 更新", " Update")
              : t(" 生成", " Build")}
        </Button>
      ) : (
        <Button kind="primary" small onClick={props.openAccount}>
          {t("填写 Riot API Key", "Add Riot API key")}
        </Button>
      )}
      {busy && <span className="muted small">{t("开发者 Key 有频率限制，大约要 2 分钟", "Development keys are rate limited: about 2 minutes")}</span>}
      {err && (
        <span className="warn-text">
          <AlertTriangle size={14} /> {err}
        </span>
      )}
    </div>
  );
}

function CompsTab(props: { L: Lookup; m: MetaState; hasKey: boolean; openAccount: () => void }) {
  const { L } = props;
  const comps = props.m.meta?.comps ?? [];
  return (
    <div className="stack">
      <MetaBar m={props.m} hasKey={props.hasKey} openAccount={props.openAccount} />
      {comps.length === 0 && props.m.meta && <p className="empty">{t("样本太少，还分不出阵容", "Too few games to tell comps apart")}</p>}
      <div className="tft-comps">
        {comps.map((c, n) => (
          <section className="st-card tft-comp" key={c.traits.join("+")}>
            <header>
              <span className="tft-rank">{n + 1}</span>
              {c.traits.map((tr) => (
                <TraitChip key={tr} L={L} id={tr} style={3} />
              ))}
              <span className="grow" />
              <Stat label={t("平均名次", "Avg place")} value={c.avg.toFixed(2)} />
              <Stat label={t("前四", "Top 4")} value={pct(c.top4)} />
              <Stat label={t("吃鸡", "Win")} value={pct(c.win)} />
              <Stat label={t("场次", "Games")} value={String(c.games)} />
            </header>
            <div className="tft-board">
              {[...c.units]
                .sort((a, b) => L.champ(a.id).cost - L.champ(b.id).cost)
                .map((u) => (
                  <Unit key={u.id} L={L} id={u.id} items={u.items} />
                ))}
            </div>
          </section>
        ))}
      </div>
    </div>
  );
}

function ItemsTab(props: { L: Lookup; data: TftStatic; m: MetaState; hasKey: boolean; openAccount: () => void }) {
  const { L, data } = props;
  const recipe = useMemo(() => {
    const m = new Map<string, (typeof data.recipes)[number]>();
    for (const r of data.recipes) {
      m.set(r.from[0] + "|" + r.from[1], r);
      m.set(r.from[1] + "|" + r.from[0], r);
    }
    return m;
  }, [data]);
  const [pick, setPick] = useState<string | null>(null);
  const picked = pick ? data.recipes.find((r) => r.id === pick) : null;

  const champs = props.m.meta?.champions ?? [];
  const [champ, setChamp] = useState<string | null>(null);
  const cs = champs.find((c) => c.id === champ) ?? null;

  return (
    <div className="stack">
      <section className="st-card">
        <header>
          <h2>{t("装备合成表", "Item recipes")}</h2>
          <span className="muted small">{t("点格子看效果", "Click a cell for details")}</span>
        </header>
        <div className="tft-recipes-wrap">
          <table className="tft-recipes">
            <thead>
              <tr>
                <th />
                {data.components.map((c) => (
                  <th key={c.id}>
                    <Icon src={c.icon} title={c.name} size={30} />
                  </th>
                ))}
              </tr>
            </thead>
            <tbody>
              {data.components.map((a) => (
                <tr key={a.id}>
                  <th>
                    <Icon src={a.icon} title={a.name} size={30} />
                  </th>
                  {data.components.map((b) => {
                    const r = recipe.get(a.id + "|" + b.id);
                    return (
                      <td key={b.id} className={r && r.id === pick ? "is-on" : ""} onClick={() => r && setPick(r.id)}>
                        {r ? <Icon src={r.icon} title={r.name} size={30} /> : null}
                      </td>
                    );
                  })}
                </tr>
              ))}
            </tbody>
          </table>
          <div className="tft-recipe-detail">
            {picked ? (
              <>
                <div className="tft-row">
                  <Icon src={picked.icon} title={picked.name} size={40} />
                  <b>{picked.name}</b>
                </div>
                <div className="tft-row muted small">
                  <Icon src={L.item(picked.from[0]).icon} title={L.item(picked.from[0]).name} size={20} /> {L.item(picked.from[0]).name} +{" "}
                  <Icon src={L.item(picked.from[1]).icon} title={L.item(picked.from[1]).name} size={20} /> {L.item(picked.from[1]).name}
                </div>
                <p className="small">{picked.desc}</p>
              </>
            ) : (
              <p className="muted small">{t("选一件装备", "Pick an item")}</p>
            )}
          </div>
        </div>
      </section>

      <section className="st-card">
        <header>
          <h2>{t("英雄出装", "Items by champion")}</h2>
        </header>
        <MetaBar m={props.m} hasKey={props.hasKey} openAccount={props.openAccount} />
        {champs.length > 0 && (
          <>
            <div className="tft-pick">
              {data.champions
                .filter((c) => champs.some((x) => x.id === c.id))
                .map((c) => (
                  <Unit key={c.id} L={L} id={c.id} size={36} onClick={() => setChamp(c.id)} on={c.id === champ} />
                ))}
            </div>
            {cs ? (
              <div className="tft-champ-items">
                <div className="tft-row">
                  <Unit L={L} id={cs.id} size={52} />
                  <Stat label={t("出场", "Played")} value={String(cs.games)} />
                  <Stat label={t("平均名次", "Avg place")} value={cs.avg.toFixed(2)} />
                </div>
                <h3>{t("常见三件套", "Common full builds")}</h3>
                {cs.builds.length === 0 && <p className="muted small">{t("样本不够", "Not enough games")}</p>}
                {cs.builds.map((b) => (
                  <div className="tft-row" key={b.items.join()}>
                    {b.items.map((it) => (
                      <span className="tft-item" key={it}>
                        <Icon src={L.item(it).icon} title={L.item(it).name} size={28} /> {L.item(it).name}
                      </span>
                    ))}
                    <span className="grow" />
                    <Stat label={t("场次", "Games")} value={String(b.games)} />
                    <Stat label={t("平均名次", "Avg place")} value={b.avg.toFixed(2)} />
                  </div>
                ))}
                <h3>{t("单件装备", "Single items")}</h3>
                <table className="st-table">
                  <thead>
                    <tr>
                      <th>{t("装备", "Item")}</th>
                      <th>{t("场次", "Games")}</th>
                      <th>{t("平均名次", "Avg place")}</th>
                      <th>{t("前四", "Top 4")}</th>
                    </tr>
                  </thead>
                  <tbody>
                    {cs.items.map((it) => (
                      <tr key={it.id}>
                        <td>
                          <span className="tft-item">
                            <Icon src={L.item(it.id).icon} title={L.item(it.id).name} size={22} /> {L.item(it.id).name}
                          </span>
                        </td>
                        <td>{it.games}</td>
                        <td>{it.avg.toFixed(2)}</td>
                        <td>{pct(it.top4)}</td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            ) : (
              <p className="muted small">{t("选一个英雄", "Pick a champion")}</p>
            )}
          </>
        )}
      </section>

      {(props.m.meta?.augments.length ?? 0) > 0 && (
        <section className="st-card">
          <header>
            <h2>{t("海克斯强化", "Augments")}</h2>
            <span className="muted small">{t("按平均名次排序，至少出现 3 次", "By average place, seen 3+ times")}</span>
          </header>
          <div className="tft-augs">
            {props.m.meta!.augments.slice(0, 40).map((a) => (
              <div className="tft-aug" key={a.id} title={L.augment(a.id).desc}>
                <Icon src={L.augment(a.id).icon} title={L.augment(a.id).name} size={28} />
                <span className="grow">{L.augment(a.id).name}</span>
                <b>{a.avg.toFixed(2)}</b>
                <span className="muted small">{a.games}</span>
              </div>
            ))}
          </div>
        </section>
      )}
    </div>
  );
}

function UnitsTab(props: { L: Lookup; data: TftStatic }) {
  const { L, data } = props;
  const [trait, setTrait] = useState<string | null>(null);
  const [champ, setChamp] = useState<string | null>(null);
  const shown = data.champions.filter((c) => !trait || c.traits.includes(trait));
  const costs = [...new Set(shown.map((c) => c.cost))].sort();
  const c = champ ? L.champ(champ) : null;
  const tr = trait ? L.trait(trait) : null;
  return (
    <div className="tft-units-layout">
      <div className="stack">
        <div className="tft-traits-filter">
          <button type="button" className={"tft-trait" + (!trait ? " is-on" : "")} onClick={() => setTrait(null)}>
            {t("全部", "All")}
          </button>
          {data.traits.map((x) => (
            <button type="button" key={x.id} className={"tft-trait" + (trait === x.id ? " is-on" : "")} onClick={() => setTrait(trait === x.id ? null : x.id)}>
              <Icon src={x.icon} title={x.name} size={16} /> {x.name}
            </button>
          ))}
        </div>
        {costs.map((cost) => (
          <section key={cost} className="tft-cost-row">
            <span className={`tft-cost-label tft-cost-${cost}`}>{cost}</span>
            <div className="tft-pick">
              {shown
                .filter((x) => x.cost === cost)
                .map((x) => (
                  <Unit key={x.id} L={L} id={x.id} size={48} onClick={() => setChamp(x.id)} on={x.id === champ} />
                ))}
            </div>
          </section>
        ))}
      </div>
      <aside className="st-card tft-side">
        {tr && (
          <div className="stack">
            <div className="tft-row">
              <Icon src={tr.icon} title={tr.name} size={28} />
              <b>{tr.name}</b>
            </div>
            <p className="small">{tr.desc}</p>
            <div className="tft-row">
              {tr.breakpoints.map((b) => (
                <span key={b.min} className={`tft-bp tft-style-${b.style}`}>
                  {b.min}
                </span>
              ))}
            </div>
          </div>
        )}
        {c ? (
          <div className="stack">
            <Unit L={L} id={c.id} size={64} />
            <div className="tft-row">
              {c.traits.map((x) => (
                <TraitChip key={x} L={L} id={x} />
              ))}
            </div>
            <b>{c.ability.name}</b>
            <p className="small">{c.ability.desc}</p>
          </div>
        ) : (
          !tr && <p className="muted small">{t("点英雄看技能，点羁绊筛选", "Click a champion for its ability, a trait to filter")}</p>
        )}
      </aside>
    </div>
  );
}

function ReviewTab(props: { L: Lookup; settings: Settings; onSaved: (s: Settings) => void }) {
  const { L } = props;
  const acct = props.settings.tft;
  const has = !!(acct?.riotId && acct?.apiKey);
  const [games, setGames] = useState<TftGame[] | null>(null);
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const [editing, setEditing] = useState(!has);
  const load = () => {
    setBusy(true);
    setErr(null);
    api
      .tftHistory(20)
      .then((r) => setGames(r.games))
      .catch((e) => setErr(errText(e)))
      .finally(() => setBusy(false));
  };
  useEffect(() => {
    if (has) load();
  }, [has, acct?.riotId, acct?.platform, acct?.apiKey]);

  const sum = useMemo(() => {
    const g = games ?? [];
    const n = g.length;
    const traits = new Map<string, number>();
    for (const x of g) for (const tr of x.traits.slice(0, 2)) traits.set(tr.id, (traits.get(tr.id) ?? 0) + 1);
    return {
      n,
      avg: n ? g.reduce((a, x) => a + x.placement, 0) / n : 0,
      top4: n ? g.filter((x) => x.placement <= 4).length / n : 0,
      wins: g.filter((x) => x.placement === 1).length,
      traits: [...traits.entries()].sort((a, b) => b[1] - a[1]).slice(0, 5),
    };
  }, [games]);

  if (editing) {
    return (
      <section className="st-card">
        <header>
          <h2>{t("Riot 账号", "Riot account")}</h2>
        </header>
        <AccountForm settings={props.settings} onSaved={props.onSaved} onDone={() => setEditing(false)} />
      </section>
    );
  }
  return (
    <div className="stack">
      <div className="tft-metabar">
        <span className="muted small">
          {acct.riotId} · {t(PLATFORMS.find((p) => p.value === acct.platform)?.zh ?? acct.platform, PLATFORMS.find((p) => p.value === acct.platform)?.en ?? acct.platform)}
        </span>
        <Button kind="ghost" small onClick={load} disabled={busy}>
          {busy ? <Spinner /> : <RefreshCw size={14} />} {t("刷新", "Refresh")}
        </Button>
        <Button kind="ghost" small onClick={() => setEditing(true)}>
          {t("换账号 / Key", "Change account / key")}
        </Button>
        {err && (
          <span className="warn-text">
            <AlertTriangle size={14} /> {err}
          </span>
        )}
      </div>
      {games && games.length === 0 && <p className="empty">{t("最近没有云顶对局", "No recent TFT games")}</p>}
      {games && games.length > 0 && (
        <>
          <section className="st-card">
            <header>
              <h2>{t(`最近 ${sum.n} 局`, `Last ${sum.n} games`)}</h2>
              <span className="grow" />
              <Stat label={t("平均名次", "Avg place")} value={sum.avg.toFixed(2)} />
              <Stat label={t("前四率", "Top 4")} value={pct(sum.top4)} />
              <Stat label={t("吃鸡", "Wins")} value={String(sum.wins)} />
            </header>
            <div className="tft-places">
              {[...games].reverse().map((g) => (
                <span key={g.id} className={`tft-place tft-place-${g.placement}`} title={when(g.at)}>
                  {g.placement}
                </span>
              ))}
            </div>
            <div className="tft-row">
              <span className="muted small">{t("最常玩", "Played most")}</span>
              {sum.traits.map(([id, n]) => (
                <span key={id} className="tft-row">
                  <TraitChip L={L} id={id} />
                  <span className="muted small">×{n}</span>
                </span>
              ))}
            </div>
          </section>
          {games.map((g) => {
            const q = QUEUES[g.queue];
            return (
              <section className="st-card tft-game" key={g.id}>
                <header>
                  <span className={`tft-place tft-place-${g.placement} tft-place-big`}>{g.placement}</span>
                  <span className="stack-tight">
                    <b>{q ? t(q[0], q[1]) : t("云顶之弈", "TFT")}</b>
                    <span className="muted small">
                      {when(g.at)} · {t(`${g.level} 级`, `Level ${g.level}`)} · {t(`止步 ${g.round}`, `Out at ${g.round}`)} ·{" "}
                      {t(`对玩家伤害 ${g.damage}`, `${g.damage} damage to players`)}
                    </span>
                  </span>
                  <span className="grow" />
                  <span className="tft-row">
                    {g.augments.map((a) => (
                      <Icon key={a} src={L.augment(a).icon} title={L.augment(a).name} size={26} />
                    ))}
                  </span>
                </header>
                <div className="tft-row tft-wrap">
                  {g.traits.map((tr) => (
                    <TraitChip key={tr.id} L={L} id={tr.id} units={tr.units} style={tr.style} />
                  ))}
                </div>
                <div className="tft-board">
                  {g.units.map((u, n) => (
                    <Unit key={u.id + n} L={L} id={u.id} items={u.items} tier={u.tier} />
                  ))}
                </div>
              </section>
            );
          })}
        </>
      )}
      {!games && busy && (
        <p className="empty">
          <Spinner />
        </p>
      )}
    </div>
  );
}

// ---------------------------------------------------------------------------

export default function TftPage(props: { settings: Settings; onSaved: (s: Settings) => void }) {
  const [tab, setTab] = useState<Tab>(() => {
    try {
      return (localStorage.getItem("kc.tftTab") as Tab) || "comps";
    } catch {
      return "comps";
    }
  });
  const go = (x: Tab) => {
    setTab(x);
    try {
      localStorage.setItem("kc.tftTab", x);
    } catch {
      /* not kept */
    }
  };
  const [data, setData] = useState<TftStatic | null>(null);
  const [err, setErr] = useState<string | null>(null);
  const load = (force: boolean) => {
    setErr(null);
    api
      .tftStatic(force)
      .then(setData)
      .catch((e) => setErr(errText(e)));
  };
  useEffect(() => load(false), []);
  const L = useLookup(data);
  const m = useMeta();
  const hasKey = !!props.settings.tft?.apiKey;

  return (
    <div className="page tft">
      <div className="page-head">
        <h1>
          {t("云顶之弈", "Teamfight Tactics")}
          {data && <span className="count"> · {t(`S${data.set.number} ${data.set.name}`, `Set ${data.set.number} ${data.set.name}`)}</span>}
        </h1>
        <span className="grow" />
        <Segmented<Tab>
          value={tab}
          onChange={go}
          options={[
            { value: "comps", label: t("阵容", "Comps") },
            { value: "items", label: t("装备", "Items") },
            { value: "units", label: t("图鉴", "Units") },
            { value: "review", label: t("复盘", "Review") },
          ]}
        />
      </div>
      <p className="muted small">
        {t(
          "开局前参考用：阵容和出装来自高分段对局统计，不读取正在进行的对局。",
          "For before a game: comps and items come from top players' games; nothing reads the game you're playing.",
        )}
      </p>
      {err && (
        <p className="warn-text">
          <AlertTriangle size={14} /> {err}{" "}
          <button type="button" className="link" onClick={() => load(true)}>
            {t("重试", "Retry")}
          </button>
        </p>
      )}
      {!data && !err && (
        <p className="empty">
          <Spinner /> {t("正在下载云顶数据…", "Downloading TFT data…")}
        </p>
      )}
      {data && tab === "comps" && <CompsTab L={L} m={m} hasKey={hasKey} openAccount={() => go("review")} />}
      {data && tab === "items" && <ItemsTab L={L} data={data} m={m} hasKey={hasKey} openAccount={() => go("review")} />}
      {data && tab === "units" && <UnitsTab L={L} data={data} />}
      {data && tab === "review" && <ReviewTab L={L} settings={props.settings} onSaved={props.onSaved} />}
    </div>
  );
}
