import { TestBed } from '@angular/core/testing';
import { sampleAccounts } from '../../../../testing/accounts.fake-api';
import { CollectionBar } from './collection-bar';

describe('CollectionBar', () => {
  it('soma só as contas que responderam e divide a barra entre elas', async () => {
    const fixture = TestBed.createComponent(CollectionBar);
    fixture.componentRef.setInput('accounts', sampleAccounts());
    await fixture.whenStable();
    const element = fixture.nativeElement as HTMLElement;

    expect(element.querySelector('header')?.textContent).toMatch(/2,3 TB\s+de 3 TB/);
    const widths = [...element.querySelectorAll<HTMLElement>('[role="img"] span')].map((span) =>
      Math.round(parseFloat(span.style.width)),
    );
    expect(widths).toEqual([32, 29, 14]);
    expect(element.querySelectorAll('li')).toHaveLength(4);
  });
});
