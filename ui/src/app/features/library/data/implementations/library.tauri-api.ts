import type { Observable } from 'rxjs';
import type { ActivitySnapshot } from '../../../../core/ipc/bindings/ActivitySnapshot';
import type { CacheStatus } from '../../../../core/ipc/bindings/CacheStatus';
import type { CollisionReport } from '../../../../core/ipc/bindings/CollisionReport';
import type { LibraryListing } from '../../../../core/ipc/bindings/LibraryListing';
import type { MountStatus } from '../../../../core/ipc/bindings/MountStatus';
import type { LibraryOverview } from '../../../../core/ipc/bindings/LibraryOverview';
import type { SearchResults } from '../../../../core/ipc/bindings/SearchResults';
import type { Settings } from '../../../../core/ipc/bindings/Settings';
import type { AccountSummary } from '../../../../core/ipc/bindings/AccountSummary';
import type { SyncStatus } from '../../../../core/ipc/bindings/SyncStatus';
import type { WriteStatus } from '../../../../core/ipc/bindings/WriteStatus';
import { command } from '../../../../core/ipc/command';
import {
  ACTIVITY_CHANGED_EVENT,
  CACHE_STATUS_EVENT,
  event,
  LIBRARY_CHANGED_EVENT,
  MOUNT_STATUS_EVENT,
  SYNC_STATUS_EVENT,
  WRITE_STATUS_EVENT,
} from '../../../../core/ipc/events';
import { ILibraryApi } from '../i.library.api';

/** Commands de `app/src/commands/library.rs` e eventos de `app/src/events.rs`. */
export class LibraryTauriApi extends ILibraryApi {
  public override list(path: string): Observable<LibraryListing> {
    return command('library_list', { path });
  }

  public override search(query: string): Observable<SearchResults> {
    return command('library_search', { query });
  }

  public override collisions(): Observable<CollisionReport> {
    return command('library_collisions');
  }

  public override overview(): Observable<LibraryOverview> {
    return command('library_overview');
  }

  public override syncStatuses(): Observable<SyncStatus[]> {
    return command('sync_statuses');
  }

  public override syncNow(): Observable<void> {
    return command('sync_now');
  }

  public override settings(): Observable<Settings> {
    return command('get_settings');
  }

  public override saveSettings(settings: Settings): Observable<Settings> {
    return command('save_settings', { settings });
  }

  public override statusChanges(): Observable<SyncStatus> {
    return event(SYNC_STATUS_EVENT);
  }

  public override libraryChanges(): Observable<void> {
    return event(LIBRARY_CHANGED_EVENT);
  }

  public override mountStatus(): Observable<MountStatus> {
    return command('mount_status');
  }

  public override mountChanges(): Observable<MountStatus> {
    return event(MOUNT_STATUS_EVENT);
  }

  public override openMountFolder(): Observable<void> {
    return command('open_mount_folder');
  }

  public override activity(): Observable<ActivitySnapshot> {
    return command('activity_snapshot');
  }

  public override activityChanges(): Observable<void> {
    return event(ACTIVITY_CHANGED_EVENT);
  }

  public override cacheStatus(): Observable<CacheStatus> {
    return command('cache_status');
  }

  public override cacheChanges(): Observable<CacheStatus> {
    return event(CACHE_STATUS_EVENT);
  }

  public override freeCache(): Observable<CacheStatus> {
    return command('cache_free_all');
  }

  public override pin(path: string): Observable<void> {
    return command('pin_path', { path });
  }

  public override free(path: string): Observable<void> {
    return command('free_path', { path });
  }

  public override reveal(path: string, isFolder: boolean): Observable<void> {
    return command('reveal_path', { path, isFolder });
  }

  public override accounts(): Observable<AccountSummary[]> {
    return command('list_accounts');
  }

  public override writeStatus(): Observable<WriteStatus> {
    return command('write_status');
  }

  public override writeChanges(): Observable<WriteStatus> {
    return event(WRITE_STATUS_EVENT);
  }

  public override confirmDeletes(): Observable<WriteStatus> {
    return command('confirm_deletes');
  }

  public override restoreDeletes(): Observable<WriteStatus> {
    return command('restore_deletes');
  }
}
