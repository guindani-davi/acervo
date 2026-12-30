import { delay, map, type Observable, of, Subject, throwError } from 'rxjs';
import type { ActivitySnapshot } from '../core/ipc/bindings/ActivitySnapshot';
import type { AccountRef } from '../core/ipc/bindings/AccountRef';
import type { CacheStatus } from '../core/ipc/bindings/CacheStatus';
import type { LocalState } from '../core/ipc/bindings/LocalState';
import type { CollisionReport } from '../core/ipc/bindings/CollisionReport';
import type { LibraryEntry } from '../core/ipc/bindings/LibraryEntry';
import type { LibraryListing } from '../core/ipc/bindings/LibraryListing';
import type { MountStatus } from '../core/ipc/bindings/MountStatus';
import type { Transfer } from '../core/ipc/bindings/Transfer';
import type { LibraryOverview } from '../core/ipc/bindings/LibraryOverview';
import type { SearchResults } from '../core/ipc/bindings/SearchResults';
import type { Settings } from '../core/ipc/bindings/Settings';
import type { AccountSummary } from '../core/ipc/bindings/AccountSummary';
import type { SyncStatus } from '../core/ipc/bindings/SyncStatus';
import type { WriteStatus } from '../core/ipc/bindings/WriteStatus';
import { IpcError } from '../core/ipc/ipc-error';
import { ILibraryApi } from '../features/library/data/i.library.api';

const GB = 1024 ** 3;
const MB = 1024 ** 2;

export const SAMPLE_ACCOUNT_REFS: AccountRef[] = [
  { id: 'a1', email: 'acervo.um@outlook.com' },
  { id: 'a2', email: 'acervo.dois@outlook.com' },
  { id: 'a3', email: 'acervo.tres@outlook.com' },
  { id: 'a4', email: 'familia@outlook.com' },
];

interface SampleFile {
  readonly account: string;
  readonly path: string;
  readonly size: number;
}

/** Arquivos de exemplo, espalhados pelas contas como no acervo real. */
export const SAMPLE_FILES: SampleFile[] = [
  { account: 'a1', path: 'jogos/ps2/007 - Agent Under Fire (USA).7z', size: 2.1 * GB },
  { account: 'a1', path: 'jogos/ps2/Blade II (USA).7z', size: 1.4 * GB },
  { account: 'a1', path: 'jogos/ps2/God of War (USA).7z', size: 3.9 * GB },
  { account: 'a2', path: 'jogos/ps2/Shadow of the Colossus (USA).7z', size: 2.7 * GB },
  { account: 'a2', path: 'jogos/3ds/Pokemon X (USA) (En,Fr,Es) (Rev 1).7z', size: 1.6 * GB },
  { account: 'a2', path: 'jogos/3ds/Pokemon Y (USA) (En,Fr,Es) (Rev 1).7z', size: 1.6 * GB },
  { account: 'a3', path: 'jogos/snes/Chrono Trigger (USA).7z', size: 2.4 * MB },
  { account: 'a3', path: 'jogos/snes/Super Metroid (Japan, USA) (En,Ja).7z', size: 1.9 * MB },
  { account: 'a1', path: 'jogos/snes/Super Metroid (Japan, USA) (En,Ja).7z', size: 1.9 * MB },
  { account: 'a3', path: 'jogos/switch/Pokémon Legends Arceus.nsp', size: 6.2 * GB },
  { account: 'a1', path: 'filmes/Central do Brasil (1998).mkv', size: 4.3 * GB },
  { account: 'a2', path: 'filmes/Cidade de Deus (2002).mkv', size: 6.8 * GB },
  { account: 'a3', path: 'séries/Hoje É Dia de Maria/S01E01.mkv', size: 820 * MB },
  { account: 'a3', path: 'séries/Hoje É Dia de Maria/S01E02.mkv', size: 790 * MB },
  { account: 'a4', path: 'livros/Grande Sertão Veredas.epub', size: 2.2 * MB },
  {
    account: 'a4',
    path: 'músicas/Clube da Esquina/01 Tudo Que Você Podia Ser.flac',
    size: 21 * MB,
  },
];

/** O que já está no computador nos dados de exemplo (o resto fica só na nuvem). */
export function sampleLocal(): Map<string, LocalState> {
  return new Map<string, LocalState>([
    ['jogos/ps2/god of war (usa).7z', { kind: 'partial', bytes: 1.2 * GB }],
    ['jogos/snes/chrono trigger (usa).7z', { kind: 'local' }],
    ['jogos/switch', { kind: 'pinned' }],
    ['jogos/switch/pokemon legends arceus.nsp', { kind: 'pinned' }],
  ]);
}

const MINUTE = 60_000;

export function sampleStatuses(now = Date.now()): SyncStatus[] {
  return [
    {
      accountId: 'a1',
      email: 'acervo.um@outlook.com',
      state: { kind: 'idle' },
      lastSyncAt: now - 2 * MINUTE,
    },
    {
      accountId: 'a2',
      email: 'acervo.dois@outlook.com',
      state: { kind: 'syncing', itemsSeen: 12_000, resync: false },
      lastSyncAt: now - 7 * MINUTE,
    },
    {
      accountId: 'a3',
      email: 'acervo.tres@outlook.com',
      state: { kind: 'idle' },
      lastSyncAt: now - 3 * MINUTE,
    },
    {
      accountId: 'a4',
      email: 'familia@outlook.com',
      state: { kind: 'needsLogin' },
      lastSyncAt: now - 3 * 24 * 60 * MINUTE,
    },
  ];
}

/** Padrões ignorados por padrão (os mesmos de `engine::write_rules::DEFAULT_IGNORE`). */
export const DEFAULT_IGNORE = [
  '*.nsp',
  '~$*',
  '*.tmp',
  '*.part',
  '*.crdownload',
  '.~lock.*',
  'desktop.ini',
  'Thumbs.db',
];

/** A escrita de exemplo: um save subindo, uma exclusão em massa e um problema. */
export function sampleWrite(now = Date.now()): WriteStatus {
  return {
    active: true,
    pending: 2,
    current: 'jogos/gb/Pokemon Yellow.srm',
    held: [{ id: 1, path: 'filmes', isFolder: true, files: 2, bytes: 11.1 * GB }],
    problems: [
      {
        path: 'filmes/Novo filme.mkv',
        message: 'nenhuma conta tem espaço para o arquivo',
        at: now - 5 * MINUTE,
      },
    ],
  };
}

/** Contas com espaço livre, para Configurações › Gravação. */
export function sampleAccounts(): AccountSummary[] {
  const free = [310, 42, 1029, 4];
  return SAMPLE_ACCOUNT_REFS.map((ref, index) => ({
    id: ref.id,
    email: ref.email,
    displayName: null,
    baseFolder: 'Acervo',
    status: { kind: 'ready' },
    quota: { total: 1100 * GB, used: (1100 - free[index]!) * GB, remaining: free[index]! * GB },
  }));
}

/** Downloads de exemplo: o RetroArch lendo uma ROM e o Eden lendo só o começo dos jogos. */
export function sampleActivity(now = Date.now()): ActivitySnapshot {
  const transfer = (
    id: number,
    path: string,
    process: string | null,
    range: [number, number],
    fileSize: number,
    done: number,
    finishedAgo: number | null,
    error: string | null = null,
  ): Transfer => ({
    id,
    direction: 'download',
    path,
    accountId: 'a1',
    process,
    start: range[0],
    end: range[1],
    fileSize,
    bytesDone: done,
    startedAt: now - (finishedAgo ?? 0) - 4_000,
    finishedAt: finishedAgo === null ? null : now - finishedAgo,
    error,
  });
  const upload: Transfer = {
    id: 10,
    direction: 'upload',
    path: 'jogos/gb/Pokemon Yellow.srm',
    accountId: 'a3',
    process: null,
    start: 0,
    end: 32 * 1024,
    fileSize: 32 * 1024,
    bytesDone: 12 * 1024,
    startedAt: now - 1_000,
    finishedAt: null,
    error: null,
  };
  return {
    active: [
      upload,
      transfer(
        9,
        'jogos/ps2/God of War (USA).7z',
        'retroarch.exe',
        [0, 3.9 * GB],
        3.9 * GB,
        1.2 * GB,
        null,
      ),
    ],
    recent: [
      transfer(
        8,
        'jogos/switch/Pokémon Legends Arceus.nsp',
        'eden.exe',
        [0, 4 * MB],
        6.2 * GB,
        4 * MB,
        40_000,
      ),
      transfer(
        7,
        'jogos/switch/Pokémon Legends Arceus.nsp',
        'eden.exe',
        [6.2 * GB - 4 * MB, 6.2 * GB],
        6.2 * GB,
        4 * MB,
        41_000,
      ),
      transfer(
        6,
        'filmes/Cidade de Deus (2002).mkv',
        'explorer.exe',
        [0, 4 * MB],
        6.8 * GB,
        4 * MB,
        120_000,
      ),
      transfer(
        5,
        'jogos/snes/Chrono Trigger (USA).7z',
        'retroarch.exe',
        [0, 2.4 * MB],
        2.4 * MB,
        0,
        300_000,
        'sem conexão: tempo esgotado',
      ),
    ],
    processes: [
      { name: 'retroarch.exe', bytes: 1.2 * GB, reads: 2, files: 2 },
      { name: 'eden.exe', bytes: 8 * MB, reads: 2, files: 1 },
      { name: 'explorer.exe', bytes: 4 * MB, reads: 1, files: 1 },
    ],
    totalBytes: 1.2 * GB + 12 * MB,
    accounts: SAMPLE_ACCOUNT_REFS,
  };
}

const fold = (text: string): string => text.normalize('NFD').replace(/\p{M}/gu, '').toLowerCase();

const parentOf = (path: string): string => path.split('/').slice(0, -1).join('/');

const nameOf = (path: string): string => path.split('/').at(-1) ?? path;

interface Row {
  readonly account: string;
  readonly path: string;
  readonly isFolder: boolean;
  readonly size: number;
}

/**
 * API em memória do acervo: nos testes e no `ng serve`. Junta as contas do mesmo jeito que o
 * índice em Rust (pastas pelo caminho, sem diferença de maiúsculas; arquivos repetidos marcados
 * como colisão).
 */
export class LibraryFakeApi extends ILibraryApi {
  public files: SampleFile[];
  public statuses: SyncStatus[];
  public settingsValue: Settings = {
    syncIntervalMinutes: 5,
    cacheLimitGb: 50,
    ignore: [...DEFAULT_IGNORE],
    startWithWindows: true,
  };
  public write: WriteStatus = sampleWrite();
  public accountList: AccountSummary[] = sampleAccounts();
  public readonly writeEvents = new Subject<WriteStatus>();
  public syncRequests = 0;
  public mount: MountStatus = { kind: 'active', path: 'C:\\Users\\davi\\Acervo' };
  public activitySnapshot: ActivitySnapshot = sampleActivity();
  public folderOpens = 0;
  /** O que está no computador, pela chave `fold(caminho)`. */
  public local: Map<string, LocalState> = sampleLocal();
  public reveals: string[] = [];
  public readonly cacheEvents = new Subject<CacheStatus>();
  public readonly mountEvents = new Subject<MountStatus>();
  public readonly activityEvents = new Subject<void>();
  public readonly statusEvents = new Subject<SyncStatus>();
  public readonly libraryEvents = new Subject<void>();

  public constructor(
    files: SampleFile[] = SAMPLE_FILES,
    statuses: SyncStatus[] = sampleStatuses(),
    private readonly latency = 0,
  ) {
    super();
    this.files = files;
    this.statuses = statuses;
  }

  public override list(path: string): Observable<LibraryListing> {
    const clean = path.split('/').filter(Boolean).join('/');
    const rows = this.rows();
    if (clean && !rows.some((row) => row.isFolder && fold(row.path) === fold(clean))) {
      return this.fail('path_not_found', `a pasta ${clean} não existe no acervo`);
    }
    const children = rows.filter((row) => fold(parentOf(row.path)) === fold(clean));
    return this.reply({
      path: clean,
      entries: this.annotate(merge(children)),
      accounts: SAMPLE_ACCOUNT_REFS,
    });
  }

  public override search(query: string): Observable<SearchResults> {
    const words = fold(query).split(/\s+/).filter(Boolean);
    const matches = words.length
      ? this.rows().filter((row) => words.every((word) => fold(nameOf(row.path)).includes(word)))
      : [];
    return this.reply({
      query: query.trim(),
      entries: this.annotate(merge(matches)),
      truncated: false,
      accounts: SAMPLE_ACCOUNT_REFS,
    });
  }

  public override collisions(): Observable<CollisionReport> {
    return this.reply({ collisions: this.collisionGroups(), accounts: SAMPLE_ACCOUNT_REFS });
  }

  public override overview(): Observable<LibraryOverview> {
    const rows = this.rows();
    const accounts = SAMPLE_ACCOUNT_REFS.map((ref) => {
      const own = rows.filter((row) => row.account === ref.id);
      const files = own.filter((row) => !row.isFolder);
      return {
        accountId: ref.id,
        email: ref.email,
        files: files.length,
        folders: own.length - files.length,
        size: files.reduce((sum, row) => sum + row.size, 0),
        withCrc32: 0,
        withSha1: files.length,
        withQuickXor: files.length,
      };
    });
    return this.reply({
      files: accounts.reduce((sum, account) => sum + account.files, 0),
      folders: accounts.reduce((sum, account) => sum + account.folders, 0),
      size: accounts.reduce((sum, account) => sum + account.size, 0),
      collisions: this.collisionGroups().length,
      accounts,
    });
  }

  public override syncStatuses(): Observable<SyncStatus[]> {
    return this.reply(this.statuses);
  }

  public override syncNow(): Observable<void> {
    this.syncRequests += 1;
    return this.reply(undefined);
  }

  public override settings(): Observable<Settings> {
    return this.reply(this.settingsValue);
  }

  public override saveSettings(settings: Settings): Observable<Settings> {
    const seen = new Set<string>();
    this.settingsValue = {
      syncIntervalMinutes: Math.min(Math.max(settings.syncIntervalMinutes, 1), 1440),
      cacheLimitGb: Math.min(Math.max(Math.round(settings.cacheLimitGb), 1), 100_000),
      ignore: settings.ignore
        .map((pattern) => pattern.trim())
        .filter((pattern) => pattern && !seen.has(pattern.toLowerCase()))
        .filter((pattern) => seen.add(pattern.toLowerCase())),
      startWithWindows: settings.startWithWindows,
    };
    this.cacheEvents.next(this.cacheValue());
    return this.reply(this.settingsValue);
  }

  public override statusChanges(): Observable<SyncStatus> {
    return this.statusEvents;
  }

  public override libraryChanges(): Observable<void> {
    return this.libraryEvents;
  }

  public override mountStatus(): Observable<MountStatus> {
    return this.reply(this.mount);
  }

  public override mountChanges(): Observable<MountStatus> {
    return this.mountEvents;
  }

  public override openMountFolder(): Observable<void> {
    this.folderOpens += 1;
    return this.reply(undefined);
  }

  public override activity(): Observable<ActivitySnapshot> {
    return this.reply(this.activitySnapshot);
  }

  public override activityChanges(): Observable<void> {
    return this.activityEvents;
  }

  public override cacheStatus(): Observable<CacheStatus> {
    return this.reply(this.cacheValue());
  }

  public override cacheChanges(): Observable<CacheStatus> {
    return this.cacheEvents;
  }

  public override freeCache(): Observable<CacheStatus> {
    for (const [key, state] of [...this.local]) {
      if (state.kind !== 'pinned') this.local.delete(key);
    }
    return this.changedCache();
  }

  public override pin(path: string): Observable<void> {
    const prefix = fold(path);
    this.local.set(prefix, { kind: 'pinned' });
    for (const row of this.rows()) {
      if (fold(row.path).startsWith(`${prefix}/`))
        this.local.set(fold(row.path), { kind: 'pinned' });
    }
    return this.changedCache().pipe(map(() => undefined));
  }

  public override free(path: string): Observable<void> {
    const prefix = fold(path);
    for (const key of [...this.local.keys()]) {
      if (key === prefix || key.startsWith(`${prefix}/`)) this.local.delete(key);
    }
    return this.changedCache().pipe(map(() => undefined));
  }

  public override reveal(path: string): Observable<void> {
    this.reveals.push(path);
    return this.reply(undefined);
  }

  public override accounts(): Observable<AccountSummary[]> {
    return this.reply(this.accountList);
  }

  public override writeStatus(): Observable<WriteStatus> {
    return this.reply(this.write);
  }

  public override writeChanges(): Observable<WriteStatus> {
    return this.writeEvents;
  }

  public override confirmDeletes(): Observable<WriteStatus> {
    this.write = { ...this.write, held: [], pending: this.write.pending + 1 };
    return this.reply(this.write);
  }

  public override restoreDeletes(): Observable<WriteStatus> {
    this.write = { ...this.write, held: [] };
    return this.reply(this.write);
  }

  /** Uso do cache a partir de `local`. */
  public cacheValue(): CacheStatus {
    const sizes = new Map(this.files.map((file) => [fold(file.path), file.size]));
    let used = 0;
    let pinned = 0;
    let files = 0;
    for (const [key, state] of this.local) {
      const size = sizes.get(key);
      if (size === undefined) continue;
      files += 1;
      if (state.kind === 'pinned') pinned += size;
      else if (state.kind === 'partial') used += state.bytes;
      else if (state.kind === 'local') used += size;
    }
    return {
      active: this.mount.kind === 'active',
      used,
      pinned,
      limit: this.settingsValue.cacheLimitGb * GB,
      files,
    };
  }

  private changedCache(): Observable<CacheStatus> {
    const status = this.cacheValue();
    this.cacheEvents.next(status);
    return this.reply(status);
  }

  /** Preenche o que está no computador, como `Engine::annotate`. */
  private annotate(entries: LibraryEntry[]): LibraryEntry[] {
    if (this.mount.kind !== 'active') return entries;
    return entries.map((entry) => {
      const state = this.local.get(fold(entry.path)) ?? null;
      return {
        ...entry,
        local: entry.isFolder
          ? state?.kind === 'pinned'
            ? state
            : null
          : (state ?? { kind: 'cloud' }),
      };
    });
  }

  /** Arquivos e as pastas implícitas no caminho de cada um. */
  private rows(): Row[] {
    const rows = new Map<string, Row>();
    for (const file of this.files) {
      rows.set(`${file.account}:${file.path}`, { ...file, isFolder: false });
      const segments = file.path.split('/');
      for (let depth = 1; depth < segments.length; depth += 1) {
        const path = segments.slice(0, depth).join('/');
        const key = `${file.account}:${path}`;
        const existing = rows.get(key);
        rows.set(key, {
          account: file.account,
          path,
          isFolder: true,
          size: (existing?.size ?? 0) + file.size,
        });
      }
    }
    return [...rows.values()];
  }

  private collisionGroups(): CollisionReport['collisions'] {
    const groups = new Map<string, Row[]>();
    for (const row of this.rows()) {
      const group = groups.get(fold(row.path)) ?? [];
      group.push(row);
      groups.set(fold(row.path), group);
    }
    return [...groups.values()]
      .filter((group) => group.length > 1 && group.some((row) => !row.isFolder))
      .map((group) => ({
        path: group[0]!.path,
        items: group.map((row) => ({
          accountId: row.account,
          path: row.path,
          isFolder: row.isFolder,
          size: row.size,
          modifiedAt: '2026-11-20T18:30:00Z',
        })),
      }));
  }

  private reply<T>(value: T): Observable<T> {
    return of(value).pipe(delay(this.latency));
  }

  private fail<T>(code: string, message: string): Observable<T> {
    return throwError(() => new IpcError(code, message)).pipe(delay(this.latency));
  }
}

/** Pastas iguais viram uma entrada só; arquivos repetidos ficam separados e marcados. */
function merge(rows: Row[]): LibraryEntry[] {
  const groups = new Map<string, Row[]>();
  for (const row of rows) {
    const group = groups.get(fold(row.path)) ?? [];
    group.push(row);
    groups.set(fold(row.path), group);
  }
  const entries: LibraryEntry[] = [];
  for (const group of groups.values()) {
    if (group.every((row) => row.isFolder)) {
      entries.push({
        name: nameOf(group[0]!.path),
        path: group[0]!.path,
        isFolder: true,
        size: group.reduce((sum, row) => sum + row.size, 0),
        modifiedAt: '2026-12-01T10:00:00Z',
        accounts: [...new Set(group.map((row) => row.account))],
        collision: false,
        local: null,
      });
    } else {
      for (const row of group) {
        entries.push({
          name: nameOf(row.path),
          path: row.path,
          isFolder: row.isFolder,
          size: row.size,
          modifiedAt: '2026-11-20T18:30:00Z',
          accounts: [row.account],
          collision: group.length > 1,
          local: null,
        });
      }
    }
  }
  return entries.sort(
    (a, b) => Number(b.isFolder) - Number(a.isFolder) || fold(a.name).localeCompare(fold(b.name)),
  );
}
