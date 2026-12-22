# ADR 0901: Everything here is fine

- **Status:** accepted

An [anchor](#below), a [web page](https://example.com/gone.md), an [address](mailto:a@example.com) and a
placeholder [name](<file>). A [fragment](0901-links-that-are-fine.md#below), a
[query](0901-links-that-are-fine.md?plain=1), a [title](0901-links-that-are-fine.md "Itself"), a
[folder](../escapes/), a [folder without a slash](../escapes) and `code` in [`a link`](../adr/README.md).

Inline code is not a link: `[a](gone-1.md)`, ``[b](gone-2.md) ` ``, and one that
wraps: `[c](gone-3.md)
and more`.

```text
[d](gone-4.md)
~~~
[e](gone-5.md)
```

~~~~
[f](gone-6.md)
~~~
[g](gone-7.md)
~~~~

1. A fence in a list:

   ```text
   [h](gone-8.md)
   ```
