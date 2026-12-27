import { TestBed } from '@angular/core/testing';
import { provideRouter } from '@angular/router';
import { LibraryFakeApi } from '../../../../testing/library.fake-api';
import { ILibraryApi } from '../../data/i.library.api';
import { SyncSettings } from './sync-settings';

describe('SyncSettings', () => {
  async function render() {
    const api = new LibraryFakeApi();
    TestBed.configureTestingModule({
      providers: [provideRouter([]), { provide: ILibraryApi, useValue: api }],
    });
    const fixture = TestBed.createComponent(SyncSettings);
    for (let round = 0; round < 3; round += 1) {
      await fixture.whenStable();
      fixture.detectChanges();
    }
    return { api, fixture, element: fixture.nativeElement as HTMLElement };
  }

  it('grava o limite do cache sem mexer no intervalo', async () => {
    const { api, fixture, element } = await render();
    const input = element.querySelector<HTMLInputElement>('input[type=number]')!;
    expect(input.value).toBe('50');

    input.value = '80';
    input.dispatchEvent(new Event('change'));
    await fixture.whenStable();

    expect(api.settingsValue).toMatchObject({ syncIntervalMinutes: 5, cacheLimitGb: 80 });
  });

  it('volta ao limite atual se o valor for inválido', async () => {
    const { api, element } = await render();
    const input = element.querySelector<HTMLInputElement>('input[type=number]')!;

    input.value = '0';
    input.dispatchEvent(new Event('change'));

    expect(input.value).toBe('50');
    expect(api.settingsValue.cacheLimitGb).toBe(50);
  });

  it('liga e desliga o iniciar com o Windows', async () => {
    const { api, fixture, element } = await render();
    const toggle = element.querySelector<HTMLInputElement>('input[type=checkbox]')!;
    expect(toggle.checked).toBe(true);

    toggle.checked = false;
    toggle.dispatchEvent(new Event('change'));
    await fixture.whenStable();

    expect(api.settingsValue).toMatchObject({ startWithWindows: false, cacheLimitGb: 50 });
  });

  it('troca o intervalo mantendo o limite', async () => {
    const { api, fixture, element } = await render();
    const fifteen = [...element.querySelectorAll('button')].find(
      (button) => button.textContent?.trim() === '15 min',
    )!;

    fifteen.click();
    await fixture.whenStable();

    expect(api.settingsValue).toMatchObject({ syncIntervalMinutes: 15, cacheLimitGb: 50 });
  });

  it('mostra o espaço livre de cada conta para os arquivos novos', async () => {
    const { element } = await render();
    const text = element.textContent!.replace(/\s+/g, ' ');

    expect(text).toContain('acervo.tres@outlook.com 1 TB livres');
    expect(text).toContain('familia@outlook.com 4 GB livres');
  });

  it('grava a lista de ignorados sem linhas vazias', async () => {
    const { api, fixture, element } = await render();
    const textarea = element.querySelector<HTMLTextAreaElement>('textarea')!;
    const save = [...element.querySelectorAll('button')].find((button) =>
      button.textContent?.includes('Salvar lista'),
    )!;
    expect(textarea.value.split('\n')).toContain('*.nsp');
    expect(save.disabled).toBe(true);

    textarea.value = '*.nsp\n\n  *.iso  \nThumbs.db';
    textarea.dispatchEvent(new Event('input'));
    fixture.detectChanges();
    expect(save.disabled).toBe(false);
    save.click();
    await fixture.whenStable();

    expect(api.settingsValue).toMatchObject({
      cacheLimitGb: 50,
      ignore: ['*.nsp', '*.iso', 'Thumbs.db'],
    });
  });
});
