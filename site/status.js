// Read-only live status updater for nulrix.org.
// Uses same-origin GET /v1/network/overview and updates the DOM strictly via textContent.

export const STATUS_ENDPOINT = '/v1/network/overview';
export const STALE_TIP_SECS = 300;
export const REFRESH_INTERVAL_MS = 30000;

function finiteNumber(value) {
  if (typeof value === 'number') return Number.isFinite(value) ? value : null;
  if (typeof value === 'string' && /^-?\d+(\.\d+)?$/.test(value.trim())) {
    const parsed = Number(value);
    return Number.isFinite(parsed) ? parsed : null;
  }
  return null;
}

export function classifyOverview(overview, nowSec = Math.floor(Date.now() / 1000)) {
  if (!overview || typeof overview !== 'object') {
    return null;
  }
  const height = finiteNumber(overview.height);
  if (height === null || height < 0) {
    return null;
  }

  const seeds = Array.isArray(overview.seeds) ? overview.seeds.filter((s) => s && typeof s === 'object') : [];
  const onlineSeeds = seeds.filter((s) => s.status === 'synced' || s.status === 'lagging').length;
  const totalPeers = seeds.reduce((acc, s) => {
    const conns = finiteNumber(s.connections);
    return acc + (conns !== null && conns >= 0 ? Math.trunc(conns) : 0);
  }, 0);

  const tipTime = finiteNumber(overview.tip_time);
  const ageSec = tipTime !== null ? Math.max(0, nowSec - tipTime) : null;

  let tone = 'ok';
  let label = 'Synced';
  if (seeds.some((s) => s.status === 'diverged')) {
    tone = 'bad';
    label = 'Diverged';
  } else if (ageSec === null || ageSec > STALE_TIP_SECS) {
    tone = 'warn';
    label = 'Stale';
  } else if (seeds.length > 0 && onlineSeeds < seeds.length) {
    tone = 'warn';
    label = 'Degraded';
  } else if (seeds.some((s) => s.status === 'lagging')) {
    tone = 'warn';
    label = 'Lagging';
  }

  const parts = [
    `Testnet-0: ${label}`,
    `Height #${Math.trunc(height).toLocaleString('en-US')}`,
  ];
  if (seeds.length > 0) {
    parts.push(`Seeds ${onlineSeeds}/${seeds.length}`);
    parts.push(`Peers ${totalPeers}`);
  }

  return {
    tone,
    label,
    height: Math.trunc(height),
    onlineSeeds,
    totalSeeds: seeds.length,
    totalPeers,
    text: parts.join(' | '),
  };
}

export async function refreshLiveStatus({
  doc = typeof document !== 'undefined' ? document : null,
  fetchImpl = typeof fetch !== 'undefined' ? fetch : null,
  nowSec = () => Math.floor(Date.now() / 1000),
} = {}) {
  if (!doc || !fetchImpl) return null;
  const textNode = doc.getElementById('status-text');
  const dotNode = doc.getElementById('status-dot');
  if (!textNode || !dotNode) return null;

  try {
    const res = await fetchImpl(STATUS_ENDPOINT, {
      method: 'GET',
      headers: { Accept: 'application/json' },
      cache: 'no-store',
    });
    if (!res || !res.ok) return null;
    const data = await res.json();
    const summary = classifyOverview(data, nowSec());
    if (!summary) return null;

    textNode.textContent = summary.text;
    dotNode.setAttribute('class', `status-dot ${summary.tone}`);
    return summary;
  } catch {
    // Keep the static HTML fallback when the status endpoint is unreachable.
    return null;
  }
}

if (typeof document !== 'undefined' && typeof window !== 'undefined' && !globalThis.__NULRIX_SITE_TEST__) {
  const run = () => {
    refreshLiveStatus({ doc: document, fetchImpl: window.fetch.bind(window) });
  };
  if (document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', run, { once: true });
  } else {
    run();
  }
  window.setInterval(() => {
    if (!document.hidden) run();
  }, REFRESH_INTERVAL_MS);
}
