import { registerLocaleData } from '@angular/common';
import localePt from '@angular/common/locales/pt';
import { LOCALE_ID } from '@angular/core';
import { TestBed } from '@angular/core/testing';
import { provideRouter } from '@angular/router';
import { LibraryFakeApi, sampleStatuses } from '../../../../testing/library.fake-api';
import { ConfirmService } from '../../../../ui/confirm-dialog/confirm.service';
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

  it('mostra a pasta no Windows e abre no Explorer', async () => {
    const { api, element } = await render();

    expect(element.textContent).toContain('C:\\Users\\davi\\Acervo');
    const open = [...element.querySelectorAll('button')].find((b) =>
      b.textContent?.includes('Abrir no Explorer'),
    )!;
    open.click();
    expect(api.folderOpens).toBe(1);
  });

  it('mostra o uso do cache e libera depois de confirmar', async () => {
    const api = new LibraryFakeApi();
    const { element } = await render(api);
    const text = element.textContent!.replace(/\s+/g, ' ');

    expect(text).toContain('No computador 1,2 GB de 50 GB');
    expect(text).toContain('3 arquivos · fixados: 6,2 GB, fora do limite');

    const free = [...element.querySelectorAll('button')].find((b) =>
      b.textContent?.includes('Liberar o que não está fixado'),
    )!;
    free.click();
    const confirm = TestBed.inject(ConfirmService);
    expect(confirm.request()?.message).toContain('Liberar 1,2 GB do computador?');
    confirm.answer(true);
    await Promise.resolve();

    expect(api.cacheValue().used).toBe(0);
    expect(api.cacheValue().pinned).toBeGreaterThan(0);
  });

  it('segura a exclusão em massa até a pessoa responder', async () => {
    const api = new LibraryFakeApi();
    const { element } = await render(api);
    const text = element.textContent!.replace(/\s+/g, ' ');

    expect(text).toContain('Exclusões aguardando confirmação');
    expect(text).toContain('2 arquivos, 11,1 GB');
    expect(text).toContain('filmes/');

    const remove = [...element.querySelectorAll('button')].find((b) =>
      b.textContent?.includes('Apagar na nuvem'),
    )!;
    remove.click();
    const confirm = TestBed.inject(ConfirmService);
    expect(confirm.request()?.message).toContain('Apagar 2 arquivos na nuvem?');
    confirm.answer(true);
    await Promise.resolve();

    expect(api.write.held).toEqual([]);
  });

  it('restaura as exclusões em massa', async () => {
    const api = new LibraryFakeApi();
    const { element } = await render(api);

    const restore = [...element.querySelectorAll('button')].find((b) =>
      b.textContent?.includes('Restaurar'),
    )!;
    restore.click();

    expect(api.write.held).toEqual([]);
    expect(api.write.pending).toBe(2);
  });

  it('explica quando a pasta não conectou', async () => {
    const api = new LibraryFakeApi();
    api.mount = { kind: 'error', path: 'C:\\Users\\davi\\Acervo', message: 'a pasta já existe' };
    const { element } = await render(api);

    expect(element.querySelector('[role=alert]')?.textContent).toContain(
      'não conectou: a pasta já existe',
    );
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
