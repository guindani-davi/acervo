import { registerLocaleData } from '@angular/common';
import localePt from '@angular/common/locales/pt';
import {
  type ApplicationConfig,
  inject,
  LOCALE_ID,
  provideAppInitializer,
  provideBrowserGlobalErrorListeners,
} from '@angular/core';
import { provideRouter, withComponentInputBinding } from '@angular/router';
import { provideLucideConfig } from '@lucide/angular';
import { routes } from './app.routes';
import { ThemeService } from './core/appearance/theme.service';

registerLocaleData(localePt);

export const appConfig: ApplicationConfig = {
  providers: [
    provideBrowserGlobalErrorListeners(),
    provideRouter(routes, withComponentInputBinding()),
    // O script de index.html já aplicou o tema; o serviço acompanha o sistema a partir daqui.
    provideAppInitializer(() => void inject(ThemeService)),
    provideLucideConfig({ size: 18, strokeWidth: 1.5 }),
    { provide: LOCALE_ID, useValue: 'pt-BR' },
  ],
};
