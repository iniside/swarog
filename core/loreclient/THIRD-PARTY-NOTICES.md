# Notices for Lore's crates

`core/loreclient` links crates of Lore, built from https://github.com/EpicGames/lore at tag
v0.16.0 (revision 5a7cf46c69694332c54149c14b733dbbb571ddc9), and code inside that repository. No
copy of it is kept here.

| Part | Copyright | Licence |
| --- | --- | --- |
| `lore-*` crates | Copyright (c) 2026 Epic Games, Inc. | MIT |
| rpmalloc (`lore-base/native/thirdparty/rpmalloc`) | Copyright (c) 2017 Mattias Jansson | MIT |
| `swfs.lib` (`lore-revision/native/swfs`, a compiled library without its source, linked on Windows x86-64 only) | Copyright (C) 1994-2026 Epic Game Tools, Inc. | names no licence of its own; it stands in the repository, whose `LICENSE` is MIT |
| `glob-match` (`vendor/glob-match`, changed by Epic Games) | Copyright (c) 2023 Devon Govett | MIT |
| `quinn-proto` (`vendor/quinn-proto`, changed by Epic Games) | Copyright (c) 2018 The quinn Developers | MIT or Apache-2.0, used under MIT |

The MIT licence, for each row with its own copyright line:

> Permission is hereby granted, free of charge, to any person obtaining a copy of this software and
> associated documentation files (the "Software"), to deal in the Software without restriction, including
> without limitation the rights to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
> copies of the Software, and to permit persons to whom the Software is furnished to do so, subject to the
> following conditions:
>
> The above copyright notice and this permission notice shall be included in all copies or substantial
> portions of the Software.
>
> THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT
> LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO
> EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER
> IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE
> USE OR OTHER DEALINGS IN THE SOFTWARE.

The crates of crates.io that Lore brings along are under MIT, Apache-2.0, BSD-2-Clause,
BSD-3-Clause, BSL-1.0, CDLA-Permissive-2.0, MPL-2.0 (`option-ext`), Unlicense and Zlib, each with its text in the
published crate.
