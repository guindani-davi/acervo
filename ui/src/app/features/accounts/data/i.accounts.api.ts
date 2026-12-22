import type { Observable } from 'rxjs';
import type { AccountSummary } from '../../../core/ipc/bindings/AccountSummary';
import type { FolderListing } from '../../../core/ipc/bindings/FolderListing';

/** Contas conectadas ao Acervo. */
export abstract class IAccountsApi {
  /** Todas as contas, com a situação e o espaço consultados agora. */
  public abstract list(): Observable<AccountSummary[]>;

  /** Abre o login no navegador e espera a pessoa concluir. */
  public abstract add(): Observable<AccountSummary>;

  /** Cancela o login em andamento. */
  public abstract cancelLogin(): Observable<void>;

  /** Desconecta a conta (os arquivos no OneDrive não são tocados). */
  public abstract remove(accountId: string): Observable<void>;

  /** Conteúdo de uma pasta da conta, relativo à pasta-base. */
  public abstract listFolder(accountId: string, path: string): Observable<FolderListing>;
}
