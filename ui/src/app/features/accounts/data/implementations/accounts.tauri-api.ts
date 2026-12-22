import type { Observable } from 'rxjs';
import type { AccountSummary } from '../../../../core/ipc/bindings/AccountSummary';
import type { FolderListing } from '../../../../core/ipc/bindings/FolderListing';
import { command } from '../../../../core/ipc/command';
import { IAccountsApi } from '../i.accounts.api';

/** Commands de `app/src/commands/accounts.rs`. */
export class AccountsTauriApi extends IAccountsApi {
  public override list(): Observable<AccountSummary[]> {
    return command('list_accounts');
  }

  public override add(): Observable<AccountSummary> {
    return command('add_account');
  }

  public override cancelLogin(): Observable<void> {
    return command('cancel_login');
  }

  public override remove(accountId: string): Observable<void> {
    return command('remove_account', { accountId });
  }

  public override listFolder(accountId: string, path: string): Observable<FolderListing> {
    return command('list_folder', { accountId, path });
  }
}
