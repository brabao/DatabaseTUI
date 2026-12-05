---
title: Idioma
description: A interface existe em inglês e português do Brasil; como o idioma é escolhido.
---

A interface existe em inglês e português do Brasil. O idioma vem de `language = "en"` ou
`"pt-BR"` no `config.toml`; sem isso, `LANG`/`LC_ALL` começando com `pt` escolhe português
e qualquer outro valor, inglês.

```toml
language = "pt-BR"   # ou "en"
```

As outras configurações estão na [referência de configuração](../reference/config.md).
