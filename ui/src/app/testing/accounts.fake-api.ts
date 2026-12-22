import { defer, delay, type Observable, of, switchMap, throwError, timer } from 'rxjs';
import type { AccountSummary } from '../core/ipc/bindings/AccountSummary';
import type { FolderEntry } from '../core/ipc/bindings/FolderEntry';
import type { FolderListing } from '../core/ipc/bindings/FolderListing';
import { IpcError } from '../core/ipc/ipc-error';
import { IAccountsApi } from '../features/accounts/data/i.accounts.api';

const TB = 1024 ** 4;
const GB = 1024 ** 3;

/** Contas de exemplo: três cheias de 1 TB e uma com outras pastas além do acervo. */
export function sampleAccounts(): AccountSummary[] {
  return [
    account('a1', 'acervo.um@outlook.com', { used: 0.97 * TB }),
    account('a2', 'acervo.dois@outlook.com', { used: 0.88 * TB }),
    account('a3', 'acervo.tres@outlook.com', { used: 0.41 * TB }),
    {
      ...account('a4', 'familia@outlook.com', { used: 0.99 * TB }),
      status: { kind: 'needsLogin' },
      quota: null,
    },
  ];
}

function account(id: string, email: string, quota: { used: number }): AccountSummary {
  return {
    id,
    email,
    displayName: null,
    baseFolder: 'Acervo',
    status: { kind: 'ready' },
    quota: { total: TB, used: quota.used, remaining: TB - quota.used },
  };
}

const SAMPLE_TREE: Record<string, FolderEntry[]> = {
  '': [
    folder('filmes', 210 * GB, 48),
    folder('jogos', 640 * GB, 12),
    folder('livros', 18 * GB, 930),
    folder('séries', 120 * GB, 9),
  ],
  jogos: [folder('3ds', 96 * GB, 140), folder('ps2', 512 * GB, 210), folder('snes', 2 * GB, 780)],
  'jogos/3ds': [
    file('Pokemon X (USA) (En,Fr,Es) (Rev 1).7z', 1.6 * GB),
    file('Pokemon Y (USA) (En,Fr,Es) (Rev 1).7z', 1.6 * GB),
  ],
};

function folder(name: string, size: number, childCount: number): FolderEntry {
  return { id: name, name, isFolder: true, size, childCount, modifiedAt: '2026-12-01T10:00:00Z' };
}

function file(name: string, size: number): FolderEntry {
  return {
    id: name,
    name,
    isFolder: false,
    size,
    childCount: null,
    modifiedAt: '2026-11-20T18:30:00Z',
  };
}

/**
 * API em memória: nos testes e no `ng serve` (navegador, sem o Rust). `latency` simula a espera
 * da rede e do login.
 */
export class AccountsFakeApi extends IAccountsApi {
  public accounts: AccountSummary[];
  public loginOutcome: 'success' | 'cancelled' = 'success';
  public removed: string[] = [];

  public constructor(
    accounts: AccountSummary[] = sampleAccounts(),
    private readonly latency = 0,
  ) {
    super();
    this.accounts = accounts;
  }

  public override list(): Observable<AccountSummary[]> {
    return defer(() => of(this.accounts.map((item) => ({ ...item })))).pipe(delay(this.latency));
  }

  public override add(): Observable<AccountSummary> {
    // O "login" termina depois da espera, a menos que seja cancelado antes.
    return timer(this.latency * 4).pipe(
      switchMap(() => {
        const outcome = this.loginOutcome;
        this.loginOutcome = 'success';
        if (outcome === 'cancelled') {
          return throwError(() => new IpcError('login_cancelled', 'Login cancelado'));
        }
        const added = account(`n${this.accounts.length + 1}`, 'nova.conta@outlook.com', {
          used: 0.1 * TB,
        });
        this.accounts = [...this.accounts, added];
        return of(added);
      }),
    );
  }

  public override cancelLogin(): Observable<void> {
    this.loginOutcome = 'cancelled';
    return of(undefined);
  }

  public override remove(accountId: string): Observable<void> {
    this.removed.push(accountId);
    this.accounts = this.accounts.filter((item) => item.id !== accountId);
    return of(undefined).pipe(delay(this.latency));
  }

  public override listFolder(accountId: string, path: string): Observable<FolderListing> {
    return defer(() => {
      const entries = SAMPLE_TREE[path];
      if (!entries) {
        return throwError(
          () => new IpcError('folder_not_found', `A pasta Acervo/${path} não existe nesta conta`),
        );
      }
      return of({ accountId, path, entries });
    }).pipe(delay(this.latency));
  }
}
