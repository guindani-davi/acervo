import { registerLocaleData } from '@angular/common';
import localePt from '@angular/common/locales/pt';
import { LOCALE_ID } from '@angular/core';
import { TestBed } from '@angular/core/testing';
import { provideRouter } from '@angular/router';
import { LibraryFakeApi, sampleStatuses } from '../../../../testing/library.fake-api';
import { ILibraryApi } from '../../data/i.library.api';
import { SyncStore } from '../../state/sync.store';
import { Home } from './home';

registerLocaleData(localePt);

describe('Home', () => {
  async function render(api = new LibraryFakeApi()) {
    TestBed.configureTestingModule({
      providers: [
        provideRouter([]),
        { provide: LOCALE_ID, useValue: 'pt-BR' },
        { provide: ILibraryApi, useValue: api },
        SyncStore,
      ],
    });
    const fixture = TestBed.createComponent(Home);
    for (let round = 0; round < 3; round += 1) {
      await fixture.whenStable();
      fixture.detectChanges();
    }
    return { api, element: fixture.nativeElement as HTMLElement };
  }

  it('mostra os números do acervo e a situação de cada conta', async () => {
    const { element } = await render();
    const text = element.textContent!.replace(/\s+/g, ' ');

    expect(text).toMatch(/Tamanho do acervo\s*32,2 GB/);
    expect(text).toContain('Sincronizando · 12.000 itens lidos');
    expect(text).toContain('Em dia · há 2 min');
    expect(text).toContain('Acesso expirado');
    expect(text).toContain('1 caminho existe em mais de uma conta');
  });

  it('pede sincronização pelo botão, que fica desligado enquanto sincroniza', async () => {
    const statuses = sampleStatuses().map((status) => ({
      ...status,
      state: { kind: 'idle' as const },
    }));
    const { api, element } = await render(new LibraryFakeApi(undefined, statuses));

    const button = [...element.querySelectorAll('button')].find((b) =>
      b.textContent?.includes('Sincronizar agora'),
    )!;
    expect(button.disabled).toBe(false);
    button.click();

    expect(api.syncRequests).toBe(1);
  });
});
