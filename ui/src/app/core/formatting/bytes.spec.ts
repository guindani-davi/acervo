import { formatBytes } from './bytes';

describe('formatBytes', () => {
  it('usa base 1024 e vírgula decimal', () => {
    expect(formatBytes(0)).toBe('0 B');
    expect(formatBytes(1536)).toBe('1,5 KB');
    expect(formatBytes(1024 ** 4)).toBe('1 TB');
    expect(formatBytes(950 * 1024 ** 3)).toBe('950 GB');
    expect(formatBytes(3.62 * 1024 ** 4)).toBe('3,6 TB');
  });
});
