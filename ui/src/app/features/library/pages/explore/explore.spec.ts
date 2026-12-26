import { TestBed } from '@angular/core/testing';
import { provideRouter, Router } from '@angular/router';
import { LibraryFakeApi } from '../../../../testing/library.fake-api';
import { ILibraryApi } from '../../data/i.library.api';
import { SyncStore } from '../../state/sync.store';
import { Explore } from './explore';

describe('Explore', () => {
  function setup(inputs: { path?: string; q?: string } = {}) {
    TestBed.configureTestingModule({
      providers: [
        provideRouter([]),
        { provide: ILibraryApi, useValue: new LibraryFakeApi() },
        SyncStore,
      ],
    });
    const fixture = TestBed.createComponent(Explore);
    fixture.componentRef.setInput('path', inputs.path);
    fixture.componentRef.setInput('q', inputs.q);
    return { fixture, element: fixture.nativeElement as HTMLElement };
  }

  async function settle(fixture: ReturnType<typeof setup>['fixture']): Promise<void> {
    for (let round = 0; round < 3; round += 1) {
      await fixture.whenStable();
      fixture.detectChanges();
    }
  }

  const names = (element: HTMLElement) =>
    [...element.querySelectorAll('tbody tr td:first-child')].map((cell) =>
      cell.textContent?.replace(/\s+/g, ' ').trim(),
    );

  it('junta as pastas de todas as contas na raiz', async () => {
    const { fixture, element } = setup();
    await settle(fixture);

    expect(names(element)).toEqual(['filmes', 'jogos', 'livros', 'músicas', 'séries']);
    // `jogos` está em três contas: três marcadores.
    const jogos = element.querySelectorAll('tbody tr')[1]!;
    expect(jogos.querySelectorAll('app-account-marks span span')).toHaveLength(3);
  });

  it('marca o arquivo repetido entre contas', async () => {
    const { fixture, element } = setup({ path: 'jogos/snes' });
    await settle(fixture);

    expect(element.querySelectorAll('.badge')).toHaveLength(2);
    const crumbs = [...element.querySelectorAll('.breadcrumbs li')].map((li) =>
      li.textContent?.trim(),
    );
    expect(crumbs).toEqual(['Acervo', 'jogos', 'snes']);
  });

  it('busca sem diferença de acentos e mostra a pasta de cada resultado', async () => {
    const { fixture, element } = setup({ q: 'pokemon' });
    await settle(fixture);

    expect(element.textContent).toContain('3 resultados para “pokemon”');
    expect(names(element)[0]).toBe('Pokémon Legends Arceus.nspjogos/switch');
  });

  it('mostra o que está no computador em cada arquivo', async () => {
    const { fixture, element } = setup({ path: 'jogos/ps2' });
    await settle(fixture);

    const states = [...element.querySelectorAll('app-local-state-label')].map((label) =>
      label.textContent?.replace(/\s+/g, ' ').trim(),
    );
    expect(states).toEqual(['Só na nuvem', 'Só na nuvem', 'Parcial · 1,2 GB', 'Só na nuvem']);
  });

  it('fixa um arquivo pelo menu da linha', async () => {
    vi.useFakeTimers();
    try {
      const api = new LibraryFakeApi();
      TestBed.configureTestingModule({
        providers: [provideRouter([]), { provide: ILibraryApi, useValue: api }, SyncStore],
      });
      const fixture = TestBed.createComponent(Explore);
      fixture.componentRef.setInput('path', 'jogos/ps2');
      for (let round = 0; round < 3; round += 1) {
        await vi.advanceTimersByTimeAsync(1000);
        fixture.detectChanges();
      }
      const element = fixture.nativeElement as HTMLElement;

      const pin = [...element.querySelectorAll<HTMLButtonElement>('[popover] button')].find(
        (button) => button.textContent?.includes('Sempre manter'),
      )!;
      pin.click();
      for (let round = 0; round < 3; round += 1) {
        await vi.advanceTimersByTimeAsync(1000);
        fixture.detectChanges();
      }

      expect(api.local.get('jogos/ps2/007 - agent under fire (usa).7z')).toEqual({
        kind: 'pinned',
      });
      expect(element.querySelector('app-local-state-label')?.textContent).toContain('Fixado');
    } finally {
      vi.useRealTimers();
    }
  });

  it('esconde a coluna e as ações sem a pasta do Acervo', async () => {
    const api = new LibraryFakeApi();
    api.mount = { kind: 'unsupported' };
    TestBed.configureTestingModule({
      providers: [provideRouter([]), { provide: ILibraryApi, useValue: api }, SyncStore],
    });
    const fixture = TestBed.createComponent(Explore);
    fixture.componentRef.setInput('path', 'jogos/ps2');
    await settle(fixture);
    const element = fixture.nativeElement as HTMLElement;

    expect(element.textContent).not.toContain('No computador');
    expect(element.querySelector('[popover]')).toBeNull();
  });

  it('avisa quando a pasta não existe', async () => {
    const { fixture, element } = setup({ path: 'nada' });
    await settle(fixture);

    expect(element.querySelector('[role=alert]')?.textContent).toContain('não existe no acervo');
  });

  it('leva o texto digitado para a URL depois de uma pausa', async () => {
    vi.useFakeTimers();
    try {
      const { fixture, element } = setup();
      const navigate = vi.spyOn(TestBed.inject(Router), 'navigate').mockResolvedValue(true);
      fixture.detectChanges();

      const input = element.querySelector<HTMLInputElement>('input')!;
      input.value = 'zelda';
      input.dispatchEvent(new Event('input'));
      fixture.detectChanges();
      TestBed.tick();
      vi.advanceTimersByTime(300);

      expect(navigate).toHaveBeenCalledWith([], {
        queryParams: { q: 'zelda' },
        queryParamsHandling: 'merge',
        replaceUrl: true,
      });
    } finally {
      vi.useRealTimers();
    }
  });
});
