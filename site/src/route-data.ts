// Starlight route middleware: the logo in the docs header leads to the landing page of the
// page's language (/ or /pt-br/), not to Starlight's locale root (/en/), which has no page.
import { defineRouteMiddleware } from '@astrojs/starlight/route-data';
import { home } from './i18n';

export const onRequest = defineRouteMiddleware((context) => {
  const route = context.locals.starlightRoute;
  route.siteTitleHref = home(route.locale === 'pt-br' ? 'pt-br' : 'en');
});
