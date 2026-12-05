---
title: Language
description: The interface is available in English and Brazilian Portuguese; how the language is chosen.
---

The interface is available in English and Brazilian Portuguese. The language is picked
from `language = "en"` or `"pt-BR"` in `config.toml`; without it, `LANG`/`LC_ALL`
starting with `pt` selects Portuguese, anything else English.

```toml
language = "en"   # or "pt-BR"
```

The other settings are in the [configuration reference](../reference/config.md).
