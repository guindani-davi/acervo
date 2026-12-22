import { TestBed } from '@angular/core/testing';
import { LibraryFakeApi } from '../../../testing/library.fake-api';
import { ILibraryApi } from '../data/i.library.api';
import { SyncStore } from './sync.store';

describe('SyncStore', () => {
  let api: LibraryFakeApi;
  let store: SyncStore;

  beforeEach(() => {
    api = new LibraryFakeApi();
    TestBed.configureTestingModule({
      providers: [{ provide: ILibraryApi, useValue: api }, SyncStore],
    });
    store = TestBed.inject(SyncStore);
  });

  async function settle(): Promise<void> {
    TestBed.tick();
    await new Promise((resolve) => setTimeout(resolve));
    TestBed.tick();
  }

  it('carrega a situação das contas e os números do índice', async () => {
    await settle();

    expect(store.statuses()).toHaveLength(4);
    expect(store.isSyncing()).toBe(true);
    expect(store.overview()?.files).toBe(16);
    expect(store.collisionCount()).toBe(1);
  });

  it('aplica os eventos de sincronização', async () => {
    await settle();

    api.statusEvents.next({ ...api.statuses[1]!, state: { kind: 'idle' } });

    expect(store.statuses()[1]?.state.kind).toBe('idle');
    expect(store.isSyncing()).toBe(false);
  });

  it('recarrega quando o índice muda', async () => {
    await settle();
    api.files = api.files.slice(0, 3);

    api.libraryEvents.next();
    await settle();

    expect(store.overview()?.files).toBe(3);
    expect(store.version()).toBe(1);
  });

  it('pede sincronização', () => {
    store.syncNow();
    expect(api.syncRequests).toBe(1);
  });
});
