import { computed, DestroyRef, Injectable, inject, signal } from '@angular/core';
import { rxResource, takeUntilDestroyed } from '@angular/core/rxjs-interop';
import type { CacheStatus } from '../../../core/ipc/bindings/CacheStatus';
import type { MountStatus } from '../../../core/ipc/bindings/MountStatus';
import type { SyncStatus } from '../../../core/ipc/bindings/SyncStatus';
import type { WriteStatus } from '../../../core/ipc/bindings/WriteStatus';
import { IpcError } from '../../../core/ipc/ipc-error';
import { ILibraryApi } from '../data/i.library.api';

/** Intervalo para atualizar os "há 3 min". */
const CLOCK_TICK_MS = 30_000;

/**
 * Sincronização das contas e números do índice. Os eventos do Rust mantêm a situação de cada
 * conta em dia; `version` muda quando o índice muda, para as telas recarregarem.
 */
@Injectable()
export class SyncStore {
  private readonly api = inject(ILibraryApi);
  private readonly overrides = signal<ReadonlyMap<string, SyncStatus>>(new Map());
  private readonly mountOverride = signal<MountStatus | null>(null);

  /** Aumenta a cada mudança no índice. */
  public readonly version = signal(0);
  /** Hora atual, atualizada de tempos em tempos. */
  public readonly now = signal(Date.now());

  private readonly statusesResource = rxResource({
    params: () => this.version(),
    stream: () => this.api.syncStatuses(),
  });

  private readonly overviewResource = rxResource({
    params: () => this.version(),
    stream: () => this.api.overview(),
  });

  private readonly mountResource = rxResource({ stream: () => this.api.mountStatus() });

  private readonly cacheOverride = signal<CacheStatus | null>(null);
  private readonly cacheResource = rxResource({ stream: () => this.api.cacheStatus() });

  /** Uso do cache local: o último evento, senão o consultado. */
  public readonly cache = computed<CacheStatus | null>(
    () => this.cacheOverride() ?? this.cacheResource.value() ?? null,
  );
  /** Aumenta quando o que está no computador muda (download, fixar, liberar). */
  public readonly localVersion = signal(0);
  public readonly freeingCache = signal(false);

  private readonly writeOverride = signal<WriteStatus | null>(null);
  private readonly writeResource = rxResource({ stream: () => this.api.writeStatus() });

  /** A fila da escrita: o último evento, senão a consultada. */
  public readonly write = computed<WriteStatus | null>(
    () => this.writeOverride() ?? this.writeResource.value() ?? null,
  );
  /** Respondendo às exclusões em massa (os botões ficam desligados). */
  public readonly answeringDeletes = signal(false);

  /** A pasta do Acervo no Explorer: o último evento, senão a consultada. */
  public readonly mount = computed<MountStatus | null>(
    () => this.mountOverride() ?? this.mountResource.value() ?? null,
  );

  /** A situação de cada conta: a última que chegou por evento, senão a consultada. */
  public readonly statuses = computed<SyncStatus[]>(() => {
    const overrides = this.overrides();
    return (this.statusesResource.value() ?? []).map(
      (status) => overrides.get(status.accountId) ?? status,
    );
  });
  public readonly overview = computed(() => this.overviewResource.value() ?? null);
  public readonly overviewLoading = this.overviewResource.isLoading;
  public readonly overviewError = computed(() => {
    const error = this.overviewResource.error();
    return error ? IpcError.from(error) : null;
  });
  public readonly isSyncing = computed(() =>
    this.statuses().some((status) => status.state.kind === 'syncing'),
  );
  public readonly collisionCount = computed(() => this.overview()?.collisions ?? 0);

  public constructor() {
    const destroyRef = inject(DestroyRef);
    this.api
      .statusChanges()
      .pipe(takeUntilDestroyed(destroyRef))
      .subscribe((status) => {
        const next = new Map(this.overrides());
        next.set(status.accountId, status);
        this.overrides.set(next);
      });
    this.api
      .mountChanges()
      .pipe(takeUntilDestroyed(destroyRef))
      .subscribe((status) => this.mountOverride.set(status));
    this.api
      .libraryChanges()
      .pipe(takeUntilDestroyed(destroyRef))
      .subscribe(() => this.bump());
    this.api
      .writeChanges()
      .pipe(takeUntilDestroyed(destroyRef))
      .subscribe((status) => this.writeOverride.set(status));
    this.api
      .cacheChanges()
      .pipe(takeUntilDestroyed(destroyRef))
      .subscribe((status) => {
        this.cacheOverride.set(status);
        this.localVersion.update((value) => value + 1);
      });

    const clock = setInterval(() => this.now.set(Date.now()), CLOCK_TICK_MS);
    destroyRef.onDestroy(() => clearInterval(clock));
  }

  public openMountFolder(): void {
    this.api.openMountFolder().subscribe();
  }

  public syncNow(): void {
    this.api.syncNow().subscribe();
  }

  /** Libera tudo que não está fixado. */
  public freeCache(): void {
    this.freeingCache.set(true);
    this.api.freeCache().subscribe({
      next: (status) => {
        this.cacheOverride.set(status);
        this.localVersion.update((value) => value + 1);
        this.freeingCache.set(false);
      },
      error: () => this.freeingCache.set(false),
    });
  }

  /** "Apagar na nuvem" (`true`) ou "Restaurar" (`false`) as exclusões em massa. */
  public answerDeletes(confirm: boolean): void {
    this.answeringDeletes.set(true);
    const request = confirm ? this.api.confirmDeletes() : this.api.restoreDeletes();
    request.subscribe({
      next: (status) => {
        this.writeOverride.set(status);
        this.answeringDeletes.set(false);
      },
      error: () => this.answeringDeletes.set(false),
    });
  }

  /** Recarrega tudo (depois de conectar ou desconectar uma conta). */
  public bump(): void {
    this.overrides.set(new Map());
    this.version.update((value) => value + 1);
  }
}
