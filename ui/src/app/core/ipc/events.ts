import { listen } from '@tauri-apps/api/event';
import { Observable } from 'rxjs';

/** Eventos emitidos pelo Rust (`app/src/events.rs`). */
export const SYNC_STATUS_EVENT = 'sync-status';
export const LIBRARY_CHANGED_EVENT = 'library-changed';
export const ACTIVITY_CHANGED_EVENT = 'activity-changed';
export const MOUNT_STATUS_EVENT = 'mount-status';
export const CACHE_STATUS_EVENT = 'cache-status';
export const WRITE_STATUS_EVENT = 'write-status';

/** Escuta um evento do Rust enquanto houver inscrição. */
export function event<T>(name: string): Observable<T> {
  return new Observable<T>((subscriber) => {
    let stop: (() => void) | undefined;
    let closed = false;
    listen<T>(name, (message) => subscriber.next(message.payload)).then(
      (unlisten) => (closed ? unlisten() : (stop = unlisten)),
      (error: unknown) => subscriber.error(error),
    );
    return () => {
      closed = true;
      stop?.();
    };
  });
}
