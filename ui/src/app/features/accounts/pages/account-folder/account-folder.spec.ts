import { TestBed } from '@angular/core/testing';
import { provideRouter } from '@angular/router';
import { AccountsFakeApi } from '../../../../testing/accounts.fake-api';
import { IAccountsApi } from '../../data/i.accounts.api';
import { AccountsStore } from '../../state/accounts.store';
import { AccountFolder } from './account-folder';

describe('AccountFolder', () => {
  function setup(path?: string) {
    TestBed.configureTestingModule({
      providers: [
        provideRouter([]),
        { provide: IAccountsApi, useValue: new AccountsFakeApi() },
        AccountsStore,
      ],
    });
    const fixture = TestBed.createComponent(AccountFolder);
    fixture.componentRef.setInput('accountId', 'a1');
    fixture.componentRef.setInput('path', path);
    return { fixture, element: fixture.nativeElement as HTMLElement };
  }

  async function settle(fixture: ReturnType<typeof setup>['fixture']): Promise<void> {
    await fixture.whenStable();
    fixture.detectChanges();
    await fixture.whenStable();
    fixture.detectChanges();
  }

  it('lista a subpasta com o caminho em migalhas', async () => {
    const { fixture, element } = setup('jogos/3ds');
    await settle(fixture);

    const crumbs = [...element.querySelectorAll('.breadcrumbs li')].map((li) =>
      li.textContent?.trim(),
    );
    expect(crumbs).toEqual(['Acervo', 'jogos', '3ds']);
    expect(element.textContent).toContain('Pokemon X (USA) (En,Fr,Es) (Rev 1).7z');
    expect(element.textContent).toContain('1,6 GB');
  });

  it('explica quando a pasta não existe', async () => {
    const { fixture, element } = setup('não/existe');
    await settle(fixture);

    expect(element.querySelector('[role="alert"]')?.textContent).toContain(
      'não existe nesta conta',
    );
  });
});
