import { TestBed } from '@angular/core/testing';
import { provideRouter } from '@angular/router';
import { AccountsFakeApi, sampleAccounts } from '../../../../testing/accounts.fake-api';
import { ConfirmService } from '../../../../ui/confirm-dialog/confirm.service';
import { IAccountsApi } from '../../data/i.accounts.api';
import { AccountsStore } from '../../state/accounts.store';
import { AccountList } from './account-list';

describe('AccountList', () => {
  let api: AccountsFakeApi;

  function setup(accounts = sampleAccounts()) {
    api = new AccountsFakeApi(accounts);
    TestBed.configureTestingModule({
      providers: [provideRouter([]), { provide: IAccountsApi, useValue: api }, AccountsStore],
    });
    const fixture = TestBed.createComponent(AccountList);
    return { fixture, element: fixture.nativeElement as HTMLElement };
  }

  async function settle(fixture: ReturnType<typeof setup>['fixture']): Promise<void> {
    await fixture.whenStable();
    fixture.detectChanges();
  }

  it('mostra cada conta, o total e quem precisa entrar de novo', async () => {
    const { fixture, element } = setup();
    await settle(fixture);

    expect(element.querySelectorAll('app-account-card')).toHaveLength(4);
    const bar = element.querySelector('app-collection-bar');
    expect(bar?.textContent).toContain('2,3 TB');
    expect(bar?.textContent).toContain('de 3 TB');
    expect(bar?.textContent).toContain('sem dados');
    expect(element.textContent).toContain('Acesso expirado');
    expect(element.textContent).toContain('Entrar de novo');
  });

  it('sem contas, explica como começar', async () => {
    const { fixture, element } = setup([]);
    await settle(fixture);

    expect(element.textContent).toContain('Nenhuma conta conectada');
  });

  it('desconecta só depois de confirmar', async () => {
    const { fixture, element } = setup();
    await settle(fixture);
    const confirm = TestBed.inject(ConfirmService);
    const ask = vi.spyOn(confirm, 'ask').mockResolvedValue(true);

    const buttons = [...element.querySelectorAll('button')].filter((button) =>
      button.textContent?.includes('Desconectar'),
    );
    buttons[0]?.click();

    await vi.waitFor(async () => {
      await settle(fixture);
      expect(element.textContent).toContain('acervo.um@outlook.com desconectada');
    });
    expect(ask).toHaveBeenCalledOnce();
    expect(api.removed).toEqual(['a1']);
  });
});
