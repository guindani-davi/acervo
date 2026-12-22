import { TestBed } from '@angular/core/testing';
import { provideRouter } from '@angular/router';
import { LibraryFakeApi, SAMPLE_FILES } from '../../../../testing/library.fake-api';
import { ILibraryApi } from '../../data/i.library.api';
import { SyncStore } from '../../state/sync.store';
import { Collisions } from './collisions';

describe('Collisions', () => {
  async function render(api: LibraryFakeApi) {
    TestBed.configureTestingModule({
      providers: [provideRouter([]), { provide: ILibraryApi, useValue: api }, SyncStore],
    });
    const fixture = TestBed.createComponent(Collisions);
    await fixture.whenStable();
    fixture.detectChanges();
    return fixture.nativeElement as HTMLElement;
  }

  it('lista cada caminho repetido com as contas onde está', async () => {
    const element = await render(new LibraryFakeApi());

    expect(element.querySelectorAll('li')).toHaveLength(1);
    expect(element.textContent).toContain('Super Metroid (Japan, USA) (En,Ja).7z');
    expect(element.textContent).toContain('acervo.um@outlook.com');
    expect(element.textContent).toContain('acervo.tres@outlook.com');
  });

  it('confirma quando não há colisões', async () => {
    const unique = SAMPLE_FILES.filter((file, index) => index !== 8);
    const element = await render(new LibraryFakeApi(unique));

    expect(element.textContent).toContain('Nenhum caminho repetido entre as contas');
  });
});
