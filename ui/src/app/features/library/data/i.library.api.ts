import type { Observable } from 'rxjs';
import type { ActivitySnapshot } from '../../../core/ipc/bindings/ActivitySnapshot';
import type { CacheStatus } from '../../../core/ipc/bindings/CacheStatus';
import type { CollisionReport } from '../../../core/ipc/bindings/CollisionReport';
import type { LibraryListing } from '../../../core/ipc/bindings/LibraryListing';
import type { MountStatus } from '../../../core/ipc/bindings/MountStatus';
import type { LibraryOverview } from '../../../core/ipc/bindings/LibraryOverview';
import type { SearchResults } from '../../../core/ipc/bindings/SearchResults';
import type { Settings } from '../../../core/ipc/bindings/Settings';
import type { AccountSummary } from '../../../core/ipc/bindings/AccountSummary';
import type { SyncStatus } from '../../../core/ipc/bindings/SyncStatus';
import type { WriteStatus } from '../../../core/ipc/bindings/WriteStatus';

/** O acervo unificado (lido do índice local) e a sincronização que o mantém. */
export abstract class ILibraryApi {
  /** Conteúdo de uma pasta do acervo (`''` = raiz), juntando as contas. */
  public abstract list(path: string): Observable<LibraryListing>;

  /** Busca por nome no acervo inteiro, sem diferença de maiúsculas nem acentos. */
  public abstract search(query: string): Observable<SearchResults>;

  /** Caminhos que existem em mais de uma conta. */
  public abstract collisions(): Observable<CollisionReport>;

  /** Números do índice, no total e por conta. */
  public abstract overview(): Observable<LibraryOverview>;

  /** A sincronização de cada conta agora. */
  public abstract syncStatuses(): Observable<SyncStatus[]>;

  /** Pede uma sincronização de todas as contas. */
  public abstract syncNow(): Observable<void>;

  public abstract settings(): Observable<Settings>;

  public abstract saveSettings(settings: Settings): Observable<Settings>;

  /** Cada mudança na sincronização de uma conta. */
  public abstract statusChanges(): Observable<SyncStatus>;

  /** O conteúdo do índice mudou. */
  public abstract libraryChanges(): Observable<void>;

  /** A pasta do Acervo no Explorer. */
  public abstract mountStatus(): Observable<MountStatus>;

  /** Cada mudança na pasta do Acervo. */
  public abstract mountChanges(): Observable<MountStatus>;

  /** Abre a pasta do Acervo no Explorer. */
  public abstract openMountFolder(): Observable<void>;

  /** Downloads em andamento, os recentes e o total por programa. */
  public abstract activity(): Observable<ActivitySnapshot>;

  /** Algum download começou, avançou ou terminou. */
  public abstract activityChanges(): Observable<void>;

  /** Quanto do acervo está no computador, e o limite do cache. */
  public abstract cacheStatus(): Observable<CacheStatus>;

  /** Cada mudança no uso do cache. */
  public abstract cacheChanges(): Observable<CacheStatus>;

  /** Libera tudo que não está fixado. */
  public abstract freeCache(): Observable<CacheStatus>;

  /** "Sempre manter neste dispositivo" (o download acontece em segundo plano). */
  public abstract pin(path: string): Observable<void>;

  /** "Liberar espaço" (acontece em segundo plano). */
  public abstract free(path: string): Observable<void>;

  /** Mostra o item no Explorer. */
  public abstract reveal(path: string, isFolder: boolean): Observable<void>;

  /** As contas com o espaço livre consultado agora (destino dos arquivos novos). */
  public abstract accounts(): Observable<AccountSummary[]>;

  /** O que falta ir para a nuvem, exclusões esperando confirmação e problemas. */
  public abstract writeStatus(): Observable<WriteStatus>;

  /** Cada mudança na fila da escrita. */
  public abstract writeChanges(): Observable<WriteStatus>;

  /** "Apagar na nuvem": confirma as exclusões em massa. */
  public abstract confirmDeletes(): Observable<WriteStatus>;

  /** "Restaurar": desfaz as exclusões em massa (os itens voltam para a pasta). */
  public abstract restoreDeletes(): Observable<WriteStatus>;
}
