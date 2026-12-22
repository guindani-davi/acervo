import { Pipe, type PipeTransform } from '@angular/core';
import { formatBytes } from './bytes';

@Pipe({ name: 'bytes' })
export class BytesPipe implements PipeTransform {
  public transform(bytes: number): string {
    return formatBytes(bytes);
  }
}
