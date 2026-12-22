import { TestBed } from '@angular/core/testing';
import { AccountsFakeApi, sampleAccounts } from '../../../testing/accounts.fake-api';
import { IAccountsApi } from '../data/i.accounts.api';
import { AccountsStore } from './accounts.store';

describe('AccountsStore', () => {
  let api: AccountsFakeApi;
  let store: AccountsStore;

  beforeEach(() => {
    api = new AccountsFakeApi(sampleAccounts());
    TestBed.configureTestingModule({
      providers: [{ provide: IAccountsApi, useValue: api }, AccountsStore],
    });
    store = TestBed.inject(AccountsStore);
  });

  async function loaded(): Promise<void> {
    TestBed.tick();
    await vi.waitFor(() => expect(store.hasLoaded()).toBe(true));
  }

  it('soma o espaço só das contas que responderam', async () => {
    await loaded();

    const totals = store.totals();
    expect(totals.count).toBe(4);
    expect(totals.total).toBe(3 * 1024 ** 4);
    expect(store.needingLogin().map((account) => account.id)).toEqual(['a4']);
  });

  it('adiciona uma conta e recarrega a lista', async () => {
    await loaded();

    const account = await store.addAccount();

    expect(account?.email).toBe('nova.conta@outlook.com');
    await vi.waitFor(() => expect(store.accounts()).toHaveLength(5));
    expect(store.isLoggingIn()).toBe(false);
  });

  it('login cancelado devolve null, sem erro', async () => {
    api.loginOutcome = 'cancelled';

    await expect(store.addAccount()).resolves.toBeNull();
    expect(store.isLoggingIn()).toBe(false);
  });

  it('remove a conta pela API', async () => {
    await loaded();

    await store.removeAccount('a2');

    expect(api.removed).toEqual(['a2']);
    await vi.waitFor(() => expect(store.accounts()).toHaveLength(3));
  });
});
