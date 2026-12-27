import { TestBed } from '@angular/core/testing';
import { provideRouter } from '@angular/router';
import { LibraryFakeApi } from '../../../../testing/library.fake-api';
import { ILibraryApi } from '../../data/i.library.api';
import { SyncStore } from '../../state/sync.store';
import { Activity } from './activity';

describe('Activity', () => {
  async function render(api = new LibraryFakeApi()) {
    TestBed.configureTestingModule({
      providers: [provideRouter([]), { provide: ILibraryApi, useValue: api }, SyncStore],
    });
    const fixture = TestBed.createComponent(Activity);
    await fixture.whenStable();
    fixture.detectChanges();
    return { api, fixture, element: fixture.nativeElement as HTMLElement };
  }

  it('mostra o download em andamento, o total por programa e os recentes', async () => {
    const { element } = await render();
    const text = element.textContent!.replace(/\s+/g, ' ');

    expect(text).toContain('God of War (USA).7z');
    expect(
      element
        .querySelector('progress[aria-label="Progresso de God of War (USA).7z"]')
        ?.getAttribute('value'),
    ).toBe('31');
    expect(text).toContain('retroarch.exe');
    // Eden leu 4 MB de um arquivo de 6,2 GB: leitura parcial.
    expect(text).toContain('menos de 1% do arquivo');
    expect(text).toContain('sem conexão: tempo esgotado');
  });

  it('mostra o envio em andamento e o que não foi para a nuvem', async () => {
    const { element } = await render();
    const text = element.textContent!.replace(/\s+/g, ' ');

    expect(text).toContain('Pokemon Yellow.srm');
    expect(text).toContain('Enviando para a nuvem · acervo.tres@outlook.com');
    expect(text).toContain('2 itens na fila');
    expect(text).toContain('nenhuma conta tem espaço para o arquivo');
    expect(text).toContain('Exclusões esperando confirmação');
  });

  it('recarrega quando chega um evento de atividade', async () => {
    const { api, fixture, element } = await render();
    api.activitySnapshot = { ...api.activitySnapshot, active: [] };

    api.activityEvents.next();
    await fixture.whenStable();
    fixture.detectChanges();

    expect(element.textContent).toContain('Nada no momento');
  });
});
