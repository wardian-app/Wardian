# Changelog

All notable changes to Wardian will be documented in this file. The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

Entries from `0.3.0` onward are generated automatically by release-please from Conventional Commits. Entries for `0.1.0` through `0.2.1` were backfilled from git history and are thematic summaries rather than exhaustive commit lists.

## [0.6.3](https://github.com/wardian-app/Wardian/compare/v0.6.2...v0.6.3) (2027-01-02)


### Features

* **agents:** add privileged owner roster proof ([#2093](https://github.com/wardian-app/Wardian/issues/2093)) ([8df5093](https://github.com/wardian-app/Wardian/commit/8df5093e736f73c1ae5f3f8a1570f827f7f3bf1b))
* **agents:** persist Pause across runtime recovery ([#2098](https://github.com/wardian-app/Wardian/issues/2098)) ([1f5146e](https://github.com/wardian-app/Wardian/commit/1f5146e6453400c7211f7bd43938bcebe92e76a2))
* **garden:** navigate large rosters with semantic zoom ([#2074](https://github.com/wardian-app/Wardian/issues/2074)) ([fe85917](https://github.com/wardian-app/Wardian/commit/fe859171b70eea1ba93e5b4719f75a6f4e5412a0)), closes [#2068](https://github.com/wardian-app/Wardian/issues/2068)
* **inbox:** group verified restart recovery failures ([#2083](https://github.com/wardian-app/Wardian/issues/2083)) ([c15eb39](https://github.com/wardian-app/Wardian/commit/c15eb39c11469b9887f66d5412c045789f34adf2)), closes [#2069](https://github.com/wardian-app/Wardian/issues/2069)
* **inbox:** publish standard completions for Claude turns ([#1993](https://github.com/wardian-app/Wardian/issues/1993)) ([4f73214](https://github.com/wardian-app/Wardian/commit/4f7321416c3d5b32b19d1fb266cc07ee19382db9))
* **inbox:** title workflow items by their first agent ([#2006](https://github.com/wardian-app/Wardian/issues/2006)) ([d7578b3](https://github.com/wardian-app/Wardian/commit/d7578b339e813ae675f264abc0cedf279f6e5416))
* **messaging:** add scoped execution causality ([#2075](https://github.com/wardian-app/Wardian/issues/2075)) ([e19c104](https://github.com/wardian-app/Wardian/commit/e19c104d23f7febb026faacadd4f410744de7038)), closes [#2070](https://github.com/wardian-app/Wardian/issues/2070)


### Bug Fixes

* **agents:** keep a lone Auto card inside its pane ([#2138](https://github.com/wardian-app/Wardian/issues/2138)) ([b0d2add](https://github.com/wardian-app/Wardian/commit/b0d2add103a79d8d2c7b708c2456bc9c8aa7418a)), closes [#2135](https://github.com/wardian-app/Wardian/issues/2135)
* **agents:** keep deletion from deadlocking with pause and recovery ([#2140](https://github.com/wardian-app/Wardian/issues/2140)) ([bfd9b91](https://github.com/wardian-app/Wardian/commit/bfd9b917fc4b0b061f2c4e1a891d7a09ffd94101)), closes [#2139](https://github.com/wardian-app/Wardian/issues/2139)
* **agents:** let Pause stop a Codex agent during a running turn ([#2147](https://github.com/wardian-app/Wardian/issues/2147)) ([b065959](https://github.com/wardian-app/Wardian/commit/b0659591f2eefbac7845fad1978d7c478aca8541)), closes [#2143](https://github.com/wardian-app/Wardian/issues/2143)
* **agents:** let Pause stop a session that is still starting ([#2128](https://github.com/wardian-app/Wardian/issues/2128)) ([2fe020f](https://github.com/wardian-app/Wardian/commit/2fe020f62860d05966dee6eb6dedb3afaff7b4a8))
* **antigravity:** track queued turns from the PTY footer ([#1994](https://github.com/wardian-app/Wardian/issues/1994)) ([4d48cd7](https://github.com/wardian-app/Wardian/commit/4d48cd733113ef51925d36676015e4588d2a2339))
* **automation:** give every new run one driver from its first save ([#2118](https://github.com/wardian-app/Wardian/issues/2118)) ([f35e805](https://github.com/wardian-app/Wardian/commit/f35e805c574534318c264c882a63f60a64f29c08))
* **automation:** keep a run resumable when a worktree deletion blocks it ([#2120](https://github.com/wardian-app/Wardian/issues/2120)) ([18559d0](https://github.com/wardian-app/Wardian/commit/18559d0bd9ca4f0bd225e9938d51c5ba48937e72))
* **automation:** persist due schedule occurrences ([#2107](https://github.com/wardian-app/Wardian/issues/2107)) ([c826625](https://github.com/wardian-app/Wardian/commit/c826625551466d95e414166b4436b5c4606e7d70))
* **automation:** preserve Current busy policy through final admission ([#2137](https://github.com/wardian-app/Wardian/issues/2137)) ([ed8bf29](https://github.com/wardian-app/Wardian/commit/ed8bf294b832e4e18eb418b3879e86076196a863)), closes [#2136](https://github.com/wardian-app/Wardian/issues/2136)
* **automation:** retry failed webhook deliveries without repeating accepted ones ([#2108](https://github.com/wardian-app/Wardian/issues/2108)) ([c811998](https://github.com/wardian-app/Wardian/commit/c811998114f78f9441cc63727d6841e806c1ddde))
* **automation:** run an interrupted listener run once when it is resumed or resent ([#2117](https://github.com/wardian-app/Wardian/issues/2117)) ([b1f023c](https://github.com/wardian-app/Wardian/commit/b1f023cbc4d419c8a92d4a6dd601ec8223406786))
* **automation:** settle cancellation when a run parks for approval ([#2122](https://github.com/wardian-app/Wardian/issues/2122)) ([980c29b](https://github.com/wardian-app/Wardian/commit/980c29bda7e002eb0f5653abccd34585b441d5fd))
* **chat:** follow live replies smoothly without moving readers ([#2047](https://github.com/wardian-app/Wardian/issues/2047)) ([de443ea](https://github.com/wardian-app/Wardian/commit/de443eab7919c85bc5f3a2df5b015b4813895412))
* **chat:** keep composers editable and queue follow-ups until idle ([#2043](https://github.com/wardian-app/Wardian/issues/2043)) ([0e204b8](https://github.com/wardian-app/Wardian/commit/0e204b860235b48127b9074e6ddd11e6a2bda1e1))
* **chat:** keep large adoption grants and checkpoints readable ([#2034](https://github.com/wardian-app/Wardian/issues/2034)) ([5832204](https://github.com/wardian-app/Wardian/commit/58322043b71d5760751a5689815b50157856f3fb))
* **chat:** keep the latest archived answer visible across long work tails ([#2039](https://github.com/wardian-app/Wardian/issues/2039)) ([710ab1c](https://github.com/wardian-app/Wardian/commit/710ab1cae949adeaad694696c29d06bf2fc7c104))
* **chat:** open local HTML links in the system browser ([#2050](https://github.com/wardian-app/Wardian/issues/2050)) ([5452f75](https://github.com/wardian-app/Wardian/commit/5452f7526b9c4c8497af91188166e3ae329e7c23))
* **chat:** preserve approved archive vacancies during Codex replay ([#2038](https://github.com/wardian-app/Wardian/issues/2038)) ([2739522](https://github.com/wardian-app/Wardian/commit/27395228731b36ed3797a7af4dd7b7f3b3247a19))
* **chat:** recover Codex mirror turns and publish queued final answers ([#2030](https://github.com/wardian-app/Wardian/issues/2030)) ([d17beb2](https://github.com/wardian-app/Wardian/commit/d17beb251a4637c69cd57aa6e1173edf7400fbb2))
* **chat:** refresh saved Antigravity answers on database commits ([#2035](https://github.com/wardian-app/Wardian/issues/2035)) ([aca4dd1](https://github.com/wardian-app/Wardian/commit/aca4dd12290cfb1abdcf9e81ba0ea4f005550e20))
* **chat:** show one committed Codex final across Older pages ([#2051](https://github.com/wardian-app/Wardian/issues/2051)) ([41b8bd0](https://github.com/wardian-app/Wardian/commit/41b8bd0ea706ccc59a45d652d6cf1158154cd64b))
* **ci:** keep compiler guard suite within its deadline ([#2116](https://github.com/wardian-app/Wardian/issues/2116)) ([7e24554](https://github.com/wardian-app/Wardian/commit/7e245548d0a45930e28fdf8dd13b0d827d1f2cd7))
* **claude:** grant configured optional directories without the trust prompt ([#1989](https://github.com/wardian-app/Wardian/issues/1989)) ([950f4ad](https://github.com/wardian-app/Wardian/commit/950f4ad64e56ae25da703a59714a9168e43ff082))
* **claude:** resolve owned transcripts for workspaces with spaces ([#2032](https://github.com/wardian-app/Wardian/issues/2032)) ([f756154](https://github.com/wardian-app/Wardian/commit/f756154f9b3e15443eeab70154649ea05a286b47))
* **codex:** fence queued publication after Pause ([#2159](https://github.com/wardian-app/Wardian/issues/2159)) ([1fafc65](https://github.com/wardian-app/Wardian/commit/1fafc6590d0b0db7b6f16cfebb47282a47c1ce7b)), closes [#2156](https://github.com/wardian-app/Wardian/issues/2156)
* **codex:** hold bootstrap preparation through draft creation ([#2102](https://github.com/wardian-app/Wardian/issues/2102)) ([a110b7a](https://github.com/wardian-app/Wardian/commit/a110b7aedb08e51b7f7dfc23d001c6012e6dadf4))
* **codex:** keep a new agent's first start pending until it ends or is cancelled ([#2106](https://github.com/wardian-app/Wardian/issues/2106)) ([9bf4535](https://github.com/wardian-app/Wardian/commit/9bf4535afa999f59a9bd5d268f9807b6b20109e7))
* **codex:** queue cold native delivery before socket bind ([#2096](https://github.com/wardian-app/Wardian/issues/2096)) ([8997407](https://github.com/wardian-app/Wardian/commit/8997407470f175047eaecf1ec84d426bda829139))
* **codex:** release Windows session handles during preparation ([#2101](https://github.com/wardian-app/Wardian/issues/2101)) ([727fa8f](https://github.com/wardian-app/Wardian/commit/727fa8f069db10415d54f32f8d9b062d2d718202))
* **codex:** stop passing workspace trust as a -c override ([#2058](https://github.com/wardian-app/Wardian/issues/2058)) ([8f69de4](https://github.com/wardian-app/Wardian/commit/8f69de47d73b32a9340dda4e2af72918837544aa))
* **delivery:** preserve activation authority and delivery receipts ([#2094](https://github.com/wardian-app/Wardian/issues/2094)) ([45fe9b2](https://github.com/wardian-app/Wardian/commit/45fe9b2b9338f681f3aab45dd21cc99ec1b5d871))
* **deps:** restore the security audit with zbus 6.10.0 and ws 8.23.4 ([#2134](https://github.com/wardian-app/Wardian/issues/2134)) ([71446aa](https://github.com/wardian-app/Wardian/commit/71446aa61b36f9b5615ab8d842f1ffa030296190)), closes [#2133](https://github.com/wardian-app/Wardian/issues/2133)
* **deps:** update ecdsa to 0.17.1 for the Rust audit ([#2045](https://github.com/wardian-app/Wardian/issues/2045)) ([56afc1e](https://github.com/wardian-app/Wardian/commit/56afc1e5c7ddb146cfec9ec17d880b338f05632f))
* **deps:** update zbus for RUSTSEC-2026-0752 ([#2150](https://github.com/wardian-app/Wardian/issues/2150)) ([69420a0](https://github.com/wardian-app/Wardian/commit/69420a0e2c1874da43aad160ca9f2064619c5faa)), closes [#2148](https://github.com/wardian-app/Wardian/issues/2148)
* **desktop:** box prompt delivery at IPC dispatch ([#2149](https://github.com/wardian-app/Wardian/issues/2149)) ([882e811](https://github.com/wardian-app/Wardian/commit/882e811d405eba8ee2df1a2ce1abea555a52a7a7)), closes [#2144](https://github.com/wardian-app/Wardian/issues/2144)
* **garden:** name landmarks at fit and preserve focus across roster changes ([#2087](https://github.com/wardian-app/Wardian/issues/2087)) ([d16e005](https://github.com/wardian-app/Wardian/commit/d16e00598af516f5496c9e32b6bedd7c3b2e21d8)), closes [#2078](https://github.com/wardian-app/Wardian/issues/2078)
* **linux:** repair desktop D-Bus reveal and update zbus ([#2124](https://github.com/wardian-app/Wardian/issues/2124)) ([17e6481](https://github.com/wardian-app/Wardian/commit/17e64816283dca49387eae6cbac578ea36014884))
* **release:** allow publishing without macOS ([#2065](https://github.com/wardian-app/Wardian/issues/2065)) ([c804571](https://github.com/wardian-app/Wardian/commit/c804571ba15cb8cbcdb7ed2484b28d6f1904ae20))
* **release:** keep the chat cache tool out of the app bundle ([#2066](https://github.com/wardian-app/Wardian/issues/2066)) ([05390c3](https://github.com/wardian-app/Wardian/commit/05390c3fdb1a85d0a0fae08f9884c7659eb8fbe7))
* **remote:** keep initial terminal notice out of layout ([#2153](https://github.com/wardian-app/Wardian/issues/2153)) ([7d14b9b](https://github.com/wardian-app/Wardian/commit/7d14b9bfcb26f026e72191d7bf5cab5a9f4a77f7)), closes [#2152](https://github.com/wardian-app/Wardian/issues/2152)
* **remote:** preserve drafts across agent navigation ([#2086](https://github.com/wardian-app/Wardian/issues/2086)) ([995956f](https://github.com/wardian-app/Wardian/commit/995956f14d83e10b12c392e594cb93353f09cc6d)), closes [#2085](https://github.com/wardian-app/Wardian/issues/2085)
* **remote:** read visible assistant answers without an extra tap ([#2027](https://github.com/wardian-app/Wardian/issues/2027)) ([dd92a52](https://github.com/wardian-app/Wardian/commit/dd92a5253566c9ef1b36f6c4dbc6d5a24e818ca3))
* **remote:** restore terminal use after reconnect ([#2146](https://github.com/wardian-app/Wardian/issues/2146)) ([ffbecff](https://github.com/wardian-app/Wardian/commit/ffbecff824062264c088447a6b6a5bdf55ccfc12)), closes [#2142](https://github.com/wardian-app/Wardian/issues/2142)
* **remote:** show Discard closed draft only for confirmed unsent work ([#2151](https://github.com/wardian-app/Wardian/issues/2151)) ([b6825b7](https://github.com/wardian-app/Wardian/commit/b6825b7f2d1068b9f5c724ba87c149b923320d0e)), closes [#2141](https://github.com/wardian-app/Wardian/issues/2141)
* **spawn:** confirm durable registration from saved identity ([#1969](https://github.com/wardian-app/Wardian/issues/1969)) ([f3171e9](https://github.com/wardian-app/Wardian/commit/f3171e96ff2f2165ea39520ad1f748594e4e8152))
* **test:** isolate Windows native provider startup paths ([#2158](https://github.com/wardian-app/Wardian/issues/2158)) ([ae70425](https://github.com/wardian-app/Wardian/commit/ae704258e08b6e1a8a5c5f49742cc9aaff876437)), closes [#2155](https://github.com/wardian-app/Wardian/issues/2155)
* **ui:** remove the model line from the desktop agent list ([#2105](https://github.com/wardian-app/Wardian/issues/2105)) ([a5e8131](https://github.com/wardian-app/Wardian/commit/a5e81317a44eb93fff698200f9c37a513b67fea4))
* **ui:** show model names without source prefixes ([#2092](https://github.com/wardian-app/Wardian/issues/2092)) ([2a5e360](https://github.com/wardian-app/Wardian/commit/2a5e360c3db189d99de9f4fd7ec54bb960009ec8))
* **watch:** preserve terminal cursor-forward spacing ([#1985](https://github.com/wardian-app/Wardian/issues/1985)) ([1e0ef5b](https://github.com/wardian-app/Wardian/commit/1e0ef5ba84cd4f2954fbcc4b5dec6f0ffb287ffc))


### Performance

* **garden:** preserve rapid zoom gestures and reduce redraws ([#2055](https://github.com/wardian-app/Wardian/issues/2055)) ([635a5e9](https://github.com/wardian-app/Wardian/commit/635a5e989e6cd41d0ac5b1c9d0230a810e2f5d23))
* **telemetry:** defer discovery and sample only tracked process trees ([#2084](https://github.com/wardian-app/Wardian/issues/2084)) ([92342a7](https://github.com/wardian-app/Wardian/commit/92342a73bc09b86a2529950fabb2d0bf084ee04d)), closes [#2077](https://github.com/wardian-app/Wardian/issues/2077)

## [0.6.2](https://github.com/wardian-app/Wardian/compare/v0.6.1...v0.6.2) (2026-12-03)


### Features

* **cache:** recover ended Rust cache claims ([#1637](https://github.com/wardian-app/Wardian/issues/1637)) ([77ee507](https://github.com/wardian-app/Wardian/commit/77ee507d303fdf552135ad99f29bf9a4843827d1))
* **chat:** add scoped archive adoption for replaced logs ([#1750](https://github.com/wardian-app/Wardian/issues/1750)) ([44497e1](https://github.com/wardian-app/Wardian/commit/44497e103d1d97de0c5add3e3b359118ab6160a9))
* **chat:** bound history reads independently of capture ([#1615](https://github.com/wardian-app/Wardian/issues/1615)) ([8de2c8d](https://github.com/wardian-app/Wardian/commit/8de2c8d77bee2848b7a803c10bc9d1ae4e4ed492))
* **chat:** collapse each turn's work into one summary line ([#1848](https://github.com/wardian-app/Wardian/issues/1848)) ([1b6f221](https://github.com/wardian-app/Wardian/commit/1b6f221dca9663174b88ae79ecb547b992a47d96))
* **chat:** present turn work as a flat, compact log ([#1982](https://github.com/wardian-app/Wardian/issues/1982)) ([8b745cd](https://github.com/wardian-app/Wardian/commit/8b745cdbca4179037c8b3048d21acd6ef14fd312))
* **chat:** preserve preview identity through capture ([#1787](https://github.com/wardian-app/Wardian/issues/1787)) ([bc3fc79](https://github.com/wardian-app/Wardian/commit/bc3fc79582a8d10cb238ada58a721c4e8db2bbd4))
* **chat:** produce canonical turn metadata for Codex and Claude ([#1774](https://github.com/wardian-app/Wardian/issues/1774)) ([944be75](https://github.com/wardian-app/Wardian/commit/944be75ba5a0a9803d32a24a874c20d37f353b44))
* **chat:** read saved history directly from the conversation archive ([#1830](https://github.com/wardian-app/Wardian/issues/1830)) ([898fa7a](https://github.com/wardian-app/Wardian/commit/898fa7a8895fddbaed7353acd7361cab5903407d))
* **chat:** render committed turns on desktop and mobile ([#1775](https://github.com/wardian-app/Wardian/issues/1775)) ([d485a5d](https://github.com/wardian-app/Wardian/commit/d485a5d38c4ca65bb304dcc919604e797e3f6689))
* **chat:** show delivered agent messages and harness notices as what they are ([#1849](https://github.com/wardian-app/Wardian/issues/1849)) ([82fef9a](https://github.com/wardian-app/Wardian/commit/82fef9af55102426c67d09fa9b8cbb71fc21f791))
* **chat:** submit Claude composer prompts through the mod ([#1810](https://github.com/wardian-app/Wardian/issues/1810)) ([4eb7afe](https://github.com/wardian-app/Wardian/commit/4eb7afe1add077b0832307db045cd9e0f7ecb615))
* **cli:** expose desktop New Session lifecycle ([#1640](https://github.com/wardian-app/Wardian/issues/1640)) ([44b901c](https://github.com/wardian-app/Wardian/commit/44b901cd479262ada8417f2f876c4c2c3f4f8a38))
* **codex:** add bounded owner startup diagnostics ([#1490](https://github.com/wardian-app/Wardian/issues/1490)) ([740f823](https://github.com/wardian-app/Wardian/commit/740f823202486251c93d52283bb199e1ca42f15d))
* **codex:** measure owned daemon resources during socket wait ([#1575](https://github.com/wardian-app/Wardian/issues/1575)) ([394f6db](https://github.com/wardian-app/Wardian/commit/394f6dba6145100b083ebfa3f25010877c8ce177))
* **garden:** redesign canvas cartography and composition cutaways ([#1866](https://github.com/wardian-app/Wardian/issues/1866)) ([6e6b5b9](https://github.com/wardian-app/Wardian/commit/6e6b5b9493423c9a7588a6b4dc56a7c82408f5f4))
* **inbox:** filter every event kind, unread only, and search ([#1882](https://github.com/wardian-app/Wardian/issues/1882)) ([3039013](https://github.com/wardian-app/Wardian/commit/30390132eadfb9b9a24144d60fa37a9501c20d3b))
* **mcp:** add scoped external controller bridge ([#1664](https://github.com/wardian-app/Wardian/issues/1664)) ([703fdb7](https://github.com/wardian-app/Wardian/commit/703fdb7edac56dec84376bf5da4baffee3a31ba0))
* **memory:** add reviewed operator maintenance plans ([#1416](https://github.com/wardian-app/Wardian/issues/1416)) ([941f5dc](https://github.com/wardian-app/Wardian/commit/941f5dcf35e0c3547bc854a631b4c39355221ea0))
* **memory:** validate CLI prose and cap active memories per scope ([#1729](https://github.com/wardian-app/Wardian/issues/1729)) ([c372a58](https://github.com/wardian-app/Wardian/commit/c372a586bec21887f6765b556e7eff02d6a1fad6))
* **messaging:** add a wake-only mailbox wait ([#1529](https://github.com/wardian-app/Wardian/issues/1529)) ([993c572](https://github.com/wardian-app/Wardian/commit/993c5724074264772a0ee11429e466459df22b49))
* **messaging:** return Codex task results and wait on mailbox events ([#1519](https://github.com/wardian-app/Wardian/issues/1519)) ([35fd5c0](https://github.com/wardian-app/Wardian/commit/35fd5c0ee4e85e1fe19616194340b8213b4d5298))
* **remote:** add mobile Chat file attachments ([#1767](https://github.com/wardian-app/Wardian/issues/1767)) ([9c0beb0](https://github.com/wardian-app/Wardian/commit/9c0beb05d5a8d026652098674651a4ed95dd96b6))
* **remote:** add paired-client gateway and HUD pairing offers ([#1741](https://github.com/wardian-app/Wardian/issues/1741)) ([a031bca](https://github.com/wardian-app/Wardian/commit/a031bca46850ae47a23a0c92e724c0c6dae22e40))
* **remote:** expose sanitized chat capture stages ([#1425](https://github.com/wardian-app/Wardian/issues/1425)) ([7528e94](https://github.com/wardian-app/Wardian/commit/7528e943b9b9f0a3088f26d8d9a2fdff3693bd26))
* **workbench:** reveal watchlist agents in active surface ([#1389](https://github.com/wardian-app/Wardian/issues/1389)) ([728dab0](https://github.com/wardian-app/Wardian/commit/728dab0c9c8a51c9bb5002fb9de6fdfcd31f17e7))


### Bug Fixes

* acquire roster persistence exclusion before global agent locks ([#1571](https://github.com/wardian-app/Wardian/issues/1571)) ([9aa394d](https://github.com/wardian-app/Wardian/commit/9aa394dbf4b5733e20d13ef282181fcebc755f3b))
* **agent:** keep New Session ahead of background archive syncs ([#1500](https://github.com/wardian-app/Wardian/issues/1500)) ([781d8d4](https://github.com/wardian-app/Wardian/commit/781d8d4f292e303d70adfdfad46bb76e468fe5db))
* **agent:** reserve Codex restore before owner start ([#1427](https://github.com/wardian-app/Wardian/issues/1427)) ([e1ef245](https://github.com/wardian-app/Wardian/commit/e1ef245d3d36519e41801327b152864ac256a6c2))
* **agent:** restore sessions using verified ownership ([#1401](https://github.com/wardian-app/Wardian/issues/1401)) ([86deba2](https://github.com/wardian-app/Wardian/commit/86deba248933d57e3b01d3a1e9d513bf7ebf9e91))
* **agents:** fence roster persistence through removal ([#1590](https://github.com/wardian-app/Wardian/issues/1590)) ([9c170e0](https://github.com/wardian-app/Wardian/commit/9c170e071fc4356e29a9039f5b17af93dc58779d))
* **agents:** keep Codex subagent activity fresh across roster views ([#1598](https://github.com/wardian-app/Wardian/issues/1598)) ([b0bea03](https://github.com/wardian-app/Wardian/commit/b0bea03756b27c2686b2023f7fb208409f264526))
* **agents:** use portable workspace path guidance ([#1672](https://github.com/wardian-app/Wardian/issues/1672)) ([303e248](https://github.com/wardian-app/Wardian/commit/303e24844a985a498368ff82ff4fcdc8be5add06))
* **agents:** wait for replacement journal admission ([#1690](https://github.com/wardian-app/Wardian/issues/1690)) ([1765dfd](https://github.com/wardian-app/Wardian/commit/1765dfdd0d069f0eb48cea80e03443e268cf8078))
* **archive:** add approved repair for vacant narrative slots ([#1807](https://github.com/wardian-app/Wardian/issues/1807)) ([9ec2836](https://github.com/wardian-app/Wardian/commit/9ec2836bddd4d246e6f9c3ca5010d4d82ddc4fd4))
* **archive:** preserve receipt slots and stop retrying sequence gaps ([#1801](https://github.com/wardian-app/Wardian/issues/1801)) ([90f88c2](https://github.com/wardian-app/Wardian/commit/90f88c25d0dfa186916f5786359ecce33548d81a))
* **automation:** deliver artifacts through authenticated host messaging ([#1465](https://github.com/wardian-app/Wardian/issues/1465)) ([9c66a99](https://github.com/wardian-app/Wardian/commit/9c66a99dd0b0c92a79aa965a2daa606b71e5282c))
* **automations:** skip offline schedule catch-up after restore ([#1681](https://github.com/wardian-app/Wardian/issues/1681)) ([8f1bb32](https://github.com/wardian-app/Wardian/commit/8f1bb3248bea32e5c8eac4330ff750580acf2012))
* **browser:** retire closed popup sessions promptly ([#1621](https://github.com/wardian-app/Wardian/issues/1621)) ([951012b](https://github.com/wardian-app/Wardian/commit/951012b61328fc32aa32ad7037f5bc232340da6d))
* **build:** isolate rewritten Cargo outputs and bind callback routing ([#1648](https://github.com/wardian-app/Wardian/issues/1648)) ([05b38d2](https://github.com/wardian-app/Wardian/commit/05b38d275a354c2e555571c7892857bafb4644dc))
* canonicalize deadcode copy cwd on Windows ([#1597](https://github.com/wardian-app/Wardian/issues/1597)) ([67d5ffe](https://github.com/wardian-app/Wardian/commit/67d5ffe8966ecd19d590815a8fcd2aed2a5974b0))
* **chat:** an open turn reveals only the hovered row's actions ([#1867](https://github.com/wardian-app/Wardian/issues/1867)) ([6ca7421](https://github.com/wardian-app/Wardian/commit/6ca7421a13c3735603b4ee2eb2bef37f06c0435e))
* **chat:** capture growing Off-agent logs in background ([#1583](https://github.com/wardian-app/Wardian/issues/1583)) ([95b1755](https://github.com/wardian-app/Wardian/commit/95b1755eb117602c05e68f4e3697b7faddac420a))
* **chat:** continue clipped bodies with a quiet chevron ([#1880](https://github.com/wardian-app/Wardian/issues/1880)) ([aa8ac4e](https://github.com/wardian-app/Wardian/commit/aa8ac4e14f17ef1f3fbf8dce8eb7c510cf271a39))
* **chat:** correct prompt and work-log rendering ([#1758](https://github.com/wardian-app/Wardian/issues/1758)) ([aaeacea](https://github.com/wardian-app/Wardian/commit/aaeacea66142a746171710b244ac5cced292bfc2))
* **chat:** distinguish repeated Codex user mirrors ([#1434](https://github.com/wardian-app/Wardian/issues/1434)) ([2e02caa](https://github.com/wardian-app/Wardian/commit/2e02caa19f96ed85707d044d4f032f49a76d73f3))
* **chat:** keep Claude capture going past the tool-root bound ([#1921](https://github.com/wardian-app/Wardian/issues/1921)) ([ea1d96e](https://github.com/wardian-app/Wardian/commit/ea1d96e9ff39996389bd12303866329102647dd8))
* **chat:** keep open Work logs mounted as steps arrive and bound turn identity memory ([#1856](https://github.com/wardian-app/Wardian/issues/1856)) ([80eb0e2](https://github.com/wardian-app/Wardian/commit/80eb0e23295cd30917227d30fd3bcc86286320a8))
* **chat:** keep unbridged prompts in the composer ([#1808](https://github.com/wardian-app/Wardian/issues/1808)) ([55825e5](https://github.com/wardian-app/Wardian/commit/55825e5c710e24fa694a594955ee10b9a50410ee))
* **chat:** label Antigravity steps and pair their results ([#1872](https://github.com/wardian-app/Wardian/issues/1872)) ([d9ec2bb](https://github.com/wardian-app/Wardian/commit/d9ec2bb5ab18d57eed58a5d70a77f9c7e74b2315))
* **chat:** label Codex exec steps by what they run ([#1871](https://github.com/wardian-app/Wardian/issues/1871)) ([57959aa](https://github.com/wardian-app/Wardian/commit/57959aa868df6039d3106f05f81f15386b0fa1cb))
* **chat:** load first transcript after an empty source ([#1768](https://github.com/wardian-app/Wardian/issues/1768)) ([8bfe03a](https://github.com/wardian-app/Wardian/commit/8bfe03ae0c0a261eee7e9576c0e41c2b06f58059))
* **chat:** open row actions from the bubble ([#1923](https://github.com/wardian-app/Wardian/issues/1923)) ([b9c48be](https://github.com/wardian-app/Wardian/commit/b9c48be47c733b90c5068aa8e5665e4eb7dfabb8))
* **chat:** parse delivered messages by their exact producer framing ([#1855](https://github.com/wardian-app/Wardian/issues/1855)) ([fbd8dff](https://github.com/wardian-app/Wardian/commit/fbd8dffc47dd1d3128a39e85d55d6c9597f39dcd))
* **chat:** preserve focus after deferred model discovery ([#1666](https://github.com/wardian-app/Wardian/issues/1666)) ([35eaa04](https://github.com/wardian-app/Wardian/commit/35eaa040b11caf734b0bdfaad393d2d47c1c566e))
* **chat:** preserve Remote transcripts during retry ([#1802](https://github.com/wardian-app/Wardian/issues/1802)) ([50c6c9e](https://github.com/wardian-app/Wardian/commit/50c6c9e22cd53da55827e9c6c485c271720ccc91))
* **chat:** preserve the desktop answer through history refreshes ([#1794](https://github.com/wardian-app/Wardian/issues/1794)) ([14bb83b](https://github.com/wardian-app/Wardian/commit/14bb83bba668c44e7e1bdcae3f39c3d6298a2591))
* **chat:** preserve the transcript tail when an inline body loads ([#1963](https://github.com/wardian-app/Wardian/issues/1963)) ([96b052d](https://github.com/wardian-app/Wardian/commit/96b052d53d1ecce7e28c5c4fe58f7d12388931b2))
* **chat:** qualify captured Claude turns after large frames ([#1813](https://github.com/wardian-app/Wardian/issues/1813)) ([61b3d5f](https://github.com/wardian-app/Wardian/commit/61b3d5f97bccf77859d8fefcb81bde306e4974ab))
* **chat:** recognize deliveries without Claude's plugin line, from automations and in pastes ([#1869](https://github.com/wardian-app/Wardian/issues/1869)) ([2d24cd5](https://github.com/wardian-app/Wardian/commit/2d24cd5af1587b7b6bb081317ad3bd1c65016e2b))
* **chat:** reconcile Claude narration observations ([#1771](https://github.com/wardian-app/Wardian/issues/1771)) ([7fbe5e6](https://github.com/wardian-app/Wardian/commit/7fbe5e6cf6a1f040e19ba91023a6f18bae05eac3))
* **chat:** render saved message bodies inline ([#1922](https://github.com/wardian-app/Wardian/issues/1922)) ([e7db4ee](https://github.com/wardian-app/Wardian/commit/e7db4eefa9ca8760f231b6d69a70cbd90d7c1961))
* **chat:** restore copy menu focus after Escape ([#1677](https://github.com/wardian-app/Wardian/issues/1677)) ([50b0d84](https://github.com/wardian-app/Wardian/commit/50b0d840152ee02d39a11b15da4288819d733740))
* **chat:** retain Codex custom exec work cards ([#1769](https://github.com/wardian-app/Wardian/issues/1769)) ([c3e3a41](https://github.com/wardian-app/Wardian/commit/c3e3a411298dbbfca9c6d438f9c34e0b5710ed88))
* **chat:** show long answers and prompts in full ([#1870](https://github.com/wardian-app/Wardian/issues/1870)) ([7d9d865](https://github.com/wardian-app/Wardian/commit/7d9d8657628f56ab29212b5afa184a123b71fcfb))
* **chat:** show one copy of each Codex prompt and answer ([#1868](https://github.com/wardian-app/Wardian/issues/1868)) ([0869f82](https://github.com/wardian-app/Wardian/commit/0869f82b4c82f6405992bd62e82cc5019a0834d1))
* **chat:** stabilize Antigravity archive source identity ([#1788](https://github.com/wardian-app/Wardian/issues/1788)) ([daf6173](https://github.com/wardian-app/Wardian/commit/daf61731e0999117838b6ff9a3b4ffb6214ef293))
* **chat:** surface capture stalls and group saved replies ([#1749](https://github.com/wardian-app/Wardian/issues/1749)) ([8c3b1f1](https://github.com/wardian-app/Wardian/commit/8c3b1f1bcc7a0ef72df46537d54ae1d95911ec3b))
* **ci:** guard compiler writes against protected inputs ([#1582](https://github.com/wardian-app/Wardian/issues/1582)) ([3ceb13c](https://github.com/wardian-app/Wardian/commit/3ceb13cfc890e9ae905351b1624d08e82e224993))
* **ci:** repair vulnerable dependency audit failures ([#1684](https://github.com/wardian-app/Wardian/issues/1684)) ([9ac0009](https://github.com/wardian-app/Wardian/commit/9ac0009e9b2b81a4f677028a30426e05b430b442))
* **ci:** update async-trait for Rust 1.99 Clippy compatibility ([#1537](https://github.com/wardian-app/Wardian/issues/1537)) ([d7dd9ab](https://github.com/wardian-app/Wardian/commit/d7dd9ab09b5decd66f23b702f88ecb0e3354dfea))
* **ci:** update Ubuntu prerequisites and patched bundled SQLite ([#1713](https://github.com/wardian-app/Wardian/issues/1713)) ([fd36b7e](https://github.com/wardian-app/Wardian/commit/fd36b7e801a245edffaa6eba54a82f925aed04f5))
* **ci:** validate pull requests targeting stacked branches ([#1561](https://github.com/wardian-app/Wardian/issues/1561)) ([b64e241](https://github.com/wardian-app/Wardian/commit/b64e241d30e9e42bd32d9209f90ac8409571b325))
* **claude:** avoid delivery generation collisions ([#1818](https://github.com/wardian-app/Wardian/issues/1818)) ([0598468](https://github.com/wardian-app/Wardian/commit/0598468b637a7ba0315a20cc3db4c4ca415462ab))
* **claude:** confirm assigned workspace trust after stable startup ([#1448](https://github.com/wardian-app/Wardian/issues/1448)) ([456d7ff](https://github.com/wardian-app/Wardian/commit/456d7ff65135af493678265673921854adb42257))
* **claude:** deliver interactive peer messages through the Wardian mod ([#1731](https://github.com/wardian-app/Wardian/issues/1731)) ([49f4e8c](https://github.com/wardian-app/Wardian/commit/49f4e8c25965e3ecb7064e3f5771c5720dcb247a))
* **claude:** keep turn-ended notices flowing when the shared plugin store breaks ([#1901](https://github.com/wardian-app/Wardian/issues/1901)) ([090adef](https://github.com/wardian-app/Wardian/commit/090adef13548c930f5bd01bd12bc021c493a28a6))
* **claude:** never mark action required from terminal text ([#1854](https://github.com/wardian-app/Wardian/issues/1854)) ([355cb6f](https://github.com/wardian-app/Wardian/commit/355cb6fee0f2065e3c5a073fcfff910cb2b9f300))
* **claude:** only a real permission prompt line marks action required ([#1847](https://github.com/wardian-app/Wardian/issues/1847)) ([0a5a71d](https://github.com/wardian-app/Wardian/commit/0a5a71d0c6314ed63efb7287ae56f2384d81cf08))
* **claude:** preserve startup trust readiness ([#1823](https://github.com/wardian-app/Wardian/issues/1823)) ([0a5c0a4](https://github.com/wardian-app/Wardian/commit/0a5c0a4a2005a440b3ee399b51aae5d349b52c04))
* **claude:** start a reserved session that has no transcript yet ([#1898](https://github.com/wardian-app/Wardian/issues/1898)) ([ba204a3](https://github.com/wardian-app/Wardian/commit/ba204a3068c9ebd642a4f597d4227136feb1e79f))
* **claude:** verify contained process exit before releasing holds ([#1546](https://github.com/wardian-app/Wardian/issues/1546)) ([0207b94](https://github.com/wardian-app/Wardian/commit/0207b94b707715dc37d6cd29657de932eabb874b))
* **claude:** withhold Inbox completions without a provider turn verdict ([#1663](https://github.com/wardian-app/Wardian/issues/1663)) ([87f253b](https://github.com/wardian-app/Wardian/commit/87f253b93a7694369f06482a15cadfe552014fb6))
* **cli:** admit agent spawn durably before waiting for startup ([#1717](https://github.com/wardian-app/Wardian/issues/1717)) ([b8392b3](https://github.com/wardian-app/Wardian/commit/b8392b3824d13c1acd803219248771263daa007f))
* **cli:** delete persisted agents without loaded runtimes ([#1792](https://github.com/wardian-app/Wardian/issues/1792)) ([00f391d](https://github.com/wardian-app/Wardian/commit/00f391d2575631828f6a1f82bdd1be317e1de5ae))
* **cli:** extend live Inbox read deadline ([#1458](https://github.com/wardian-app/Wardian/issues/1458)) ([61aba09](https://github.com/wardian-app/Wardian/commit/61aba0988afe57f6a7aa982c2c782d6f67bc6884))
* **codex:** accept absent macOS ACL in private home ([#1396](https://github.com/wardian-app/Wardian/issues/1396)) ([b98ec82](https://github.com/wardian-app/Wardian/commit/b98ec8213183355cd9bfc8b3b22f33d8f147e304))
* **codex:** bind stop ownership to terminal generations ([#1791](https://github.com/wardian-app/Wardian/issues/1791)) ([c488516](https://github.com/wardian-app/Wardian/commit/c4885166d9f005fc75586dfa6e38cb4877b84146))
* **codex:** bound cold-start grace and keep Stop responsive ([#1826](https://github.com/wardian-app/Wardian/issues/1826)) ([c666e89](https://github.com/wardian-app/Wardian/commit/c666e8936922468c766814445299aa8af2f8acf7))
* **codex:** capture bounded startup stderr safely ([#1564](https://github.com/wardian-app/Wardian/issues/1564)) ([90d52a3](https://github.com/wardian-app/Wardian/commit/90d52a3178f6218e72c4ef130bb67e2103a70671))
* **codex:** capture terminal wheel before xterm ([#1400](https://github.com/wardian-app/Wardian/issues/1400)) ([71bc5d8](https://github.com/wardian-app/Wardian/commit/71bc5d8717eecfce26992c19261fb7b387620433))
* **codex:** contain shared owner before execution ([#1736](https://github.com/wardian-app/Wardian/issues/1736)) ([8477766](https://github.com/wardian-app/Wardian/commit/8477766a3b3b3b51a8ea47f4b0c5b2ed2d28f143))
* **codex:** inherit headless agent MCP profiles ([#1789](https://github.com/wardian-app/Wardian/issues/1789)) ([f4e8ee1](https://github.com/wardian-app/Wardian/commit/f4e8ee164142951fea3472948e65ad04ccf7157f))
* **codex:** keep captured reviewer and launch configuration coherent ([#1685](https://github.com/wardian-app/Wardian/issues/1685)) ([8429e6a](https://github.com/wardian-app/Wardian/commit/8429e6a0f63a4805a5281faa6674d8a002fffe8d))
* **codex:** prepare saved policy before first TUI load ([#1607](https://github.com/wardian-app/Wardian/issues/1607)) ([fe71c50](https://github.com/wardian-app/Wardian/commit/fe71c509764161153fcb2b92ad4ce3a45f59976d))
* **codex:** preserve fullscreen composer across terminal restores ([#1393](https://github.com/wardian-app/Wardian/issues/1393)) ([c755134](https://github.com/wardian-app/Wardian/commit/c7551344838039f3dff35f958bbc0c8e5214a4d9))
* **codex:** recognize terminal aliases in telemetry ([#1578](https://github.com/wardian-app/Wardian/issues/1578)) ([e49b1df](https://github.com/wardian-app/Wardian/commit/e49b1dfe74aeff2491223c58f6acc0edc77ccb3c))
* **codex:** reconcile stale processing before follow-up delivery ([#1482](https://github.com/wardian-app/Wardian/issues/1482)) ([9f6ec36](https://github.com/wardian-app/Wardian/commit/9f6ec36831c9dbb837aaa7fe9e56e1dd8cd543dc))
* **codex:** reject approvals in unattended background turns instead of hanging ([#1895](https://github.com/wardian-app/Wardian/issues/1895)) ([771c8e3](https://github.com/wardian-app/Wardian/commit/771c8e31e44d1fc3c4f0d356ac3f25e9a985d85d))
* **codex:** remove unsupported private catalogue cache ([#1581](https://github.com/wardian-app/Wardian/issues/1581)) ([d8011e4](https://github.com/wardian-app/Wardian/commit/d8011e481746b1e07d437360dc13c10998e52ec1))
* **codex:** require thread writer evidence before hold release ([#1742](https://github.com/wardian-app/Wardian/issues/1742)) ([0f855b0](https://github.com/wardian-app/Wardian/commit/0f855b00c1f541f7b54340f4c07175ae15ed04af))
* **codex:** resolve upstream home consistently during preparation ([#1600](https://github.com/wardian-app/Wardian/issues/1600)) ([47f719e](https://github.com/wardian-app/Wardian/commit/47f719e2355833fa0ab387d9b268390839252b58))
* **codex:** serialize startup with background index observation ([#1635](https://github.com/wardian-app/Wardian/issues/1635)) ([c27728f](https://github.com/wardian-app/Wardian/commit/c27728f48ac4b543c714ed9c567c4f92e00566fb))
* **codex:** silence managed MCP on Windows ([#1391](https://github.com/wardian-app/Wardian/issues/1391)) ([fc2c87f](https://github.com/wardian-app/Wardian/commit/fc2c87fd72550dd73d849b183ab4ef39b9729038))
* **control:** preserve Windows pipe listener liveness ([#1573](https://github.com/wardian-app/Wardian/issues/1573)) ([19e2f01](https://github.com/wardian-app/Wardian/commit/19e2f014dd4557649df689f3f859e6cc80d06940))
* **delivery:** close the native record when an Off agent falls back to headless ([#1893](https://github.com/wardian-app/Wardian/issues/1893)) ([57369c4](https://github.com/wardian-app/Wardian/commit/57369c45b87240803550b5151351f5ceb28ff0a2))
* **delivery:** keep OpenCode and Pi conversations across headless runs ([#1897](https://github.com/wardian-app/Wardian/issues/1897)) ([e786fa5](https://github.com/wardian-app/Wardian/commit/e786fa5c50255abd29c24fb7ff9b250e8c17480f))
* **delivery:** wake pending tasks after startup ([#1446](https://github.com/wardian-app/Wardian/issues/1446)) ([084a611](https://github.com/wardian-app/Wardian/commit/084a6119afb82dd406b5932921039ba5194f4d87))
* **deps:** clear npm audit and admit audited security pins ([#1602](https://github.com/wardian-app/Wardian/issues/1602)) ([54109d7](https://github.com/wardian-app/Wardian/commit/54109d7d7ff41964743cb54234c1773dd87b74ff))
* **deps:** patch Quinn security advisories ([#1740](https://github.com/wardian-app/Wardian/issues/1740)) ([163346b](https://github.com/wardian-app/Wardian/commit/163346bd1b679d1c5edcf2ae46c8f4cf4c52e8eb))
* **deps:** update cookie to 0.18.3 for RustSec audit ([#1825](https://github.com/wardian-app/Wardian/issues/1825)) ([a058cd2](https://github.com/wardian-app/Wardian/commit/a058cd20f81aa5ae66d1633a6a36dd2ccd1bc31a))
* **deps:** update url for RUSTSEC-2026-0592 ([#1806](https://github.com/wardian-app/Wardian/issues/1806)) ([2b26172](https://github.com/wardian-app/Wardian/commit/2b2617231768806f6756b4c2190062e162291a7d))
* **garden:** prune scene state for deleted agents against an authoritative roster ([#1550](https://github.com/wardian-app/Wardian/issues/1550)) ([7e31291](https://github.com/wardian-app/Wardian/commit/7e312915a5597d8383f646633f470502f01a9b03))
* **garden:** reserve chrome and suppress label collisions ([#1764](https://github.com/wardian-app/Wardian/issues/1764)) ([1de3917](https://github.com/wardian-app/Wardian/commit/1de3917ea2a219ac1fbe2345d4bbffff7d67c9cb))
* **git:** refuse unknown worktree directory links before removal ([#1627](https://github.com/wardian-app/Wardian/issues/1627)) ([b2848a6](https://github.com/wardian-app/Wardian/commit/b2848a680a439e5553db3dd3622b5e9568973fda))
* **graph:** align node status with agent views ([#1443](https://github.com/wardian-app/Wardian/issues/1443)) ([6b780b0](https://github.com/wardian-app/Wardian/commit/6b780b0ef760f284ef3707e0d1f20471fa1b7389))
* **graph:** prevent stale layout capture after Re-run ([#1620](https://github.com/wardian-app/Wardian/issues/1620)) ([2e44861](https://github.com/wardian-app/Wardian/commit/2e44861e3640e8c54a6373670b63397fea1a3ec2))
* **graph:** update status color during camera animation ([#1450](https://github.com/wardian-app/Wardian/issues/1450)) ([38e2e51](https://github.com/wardian-app/Wardian/commit/38e2e51a79436571785a84e56335a285962153f6))
* **inbox:** capture Claude turn completions ([#1485](https://github.com/wardian-app/Wardian/issues/1485)) ([9082e55](https://github.com/wardian-app/Wardian/commit/9082e5599706994680a28c6a8fe98433179cc5fb))
* **inbox:** filter Claude turn-ended notices with agent completions ([#1902](https://github.com/wardian-app/Wardian/issues/1902)) ([67876b5](https://github.com/wardian-app/Wardian/commit/67876b5491c903a35085867abec07fa581bfd668))
* **inbox:** persist every provider's turn answer from the backend ([#1589](https://github.com/wardian-app/Wardian/issues/1589)) ([2a9a96c](https://github.com/wardian-app/Wardian/commit/2a9a96cdf6e4bc2a2914859040b78eb787164aca))
* **inbox:** render event history in smaller batches ([#1566](https://github.com/wardian-app/Wardian/issues/1566)) ([407ce8b](https://github.com/wardian-app/Wardian/commit/407ce8baeb482d4932ab3fb2dcc7b4cc6ea383f6))
* **inbox:** report native Claude turn-ended observations ([#1701](https://github.com/wardian-app/Wardian/issues/1701)) ([16bd749](https://github.com/wardian-app/Wardian/commit/16bd749fe281dc5fbcb4b5b01f24b24ad7eb0333))
* keep roster persistence off async executors ([#1576](https://github.com/wardian-app/Wardian/issues/1576)) ([bda082e](https://github.com/wardian-app/Wardian/commit/bda082ee28e509041875dac7dac2c8c1de835501))
* **lifecycle:** preserve archive identity and verified Codex recovery ([#1730](https://github.com/wardian-app/Wardian/issues/1730)) ([048ac3b](https://github.com/wardian-app/Wardian/commit/048ac3b73f235453fec23f904d9eecd2398f1697))
* **logging:** add UTC millisecond timestamps to debug logs ([#1667](https://github.com/wardian-app/Wardian/issues/1667)) ([6573acd](https://github.com/wardian-app/Wardian/commit/6573acdab771f61ab99650358b430586590dd5a9))
* **mcp:** handle concurrent calls in a single Windows bridge ([#1711](https://github.com/wardian-app/Wardian/issues/1711)) ([97796e8](https://github.com/wardian-app/Wardian/commit/97796e85efc481b57b6fe5525d474bfcea0928b5))
* **mcp:** report late worker output failures ([#1715](https://github.com/wardian-app/Wardian/issues/1715)) ([1a86c75](https://github.com/wardian-app/Wardian/commit/1a86c75e28bf2f15acbf00ff9e2fd68a323bffe8))
* **memory:** balance startup recall across memory kinds ([#1413](https://github.com/wardian-app/Wardian/issues/1413)) ([b529359](https://github.com/wardian-app/Wardian/commit/b5293596cc27359034a9d50731b6706a389db3bc))
* **memory:** classify active checkpoints in retention guidance ([#1411](https://github.com/wardian-app/Wardian/issues/1411)) ([83bf50e](https://github.com/wardian-app/Wardian/commit/83bf50ee6b7e724aa3a7a12a6d7f23230faa64fd))
* **memory:** reject duplicate maintenance scope keys ([#1420](https://github.com/wardian-app/Wardian/issues/1420)) ([2449c1d](https://github.com/wardian-app/Wardian/commit/2449c1d7ccdc4658d2165b20f30fd1cccf54dd99))
* **memory:** show a useful digest in native maintenance confirmation ([#1417](https://github.com/wardian-app/Wardian/issues/1417)) ([9cfe2e2](https://github.com/wardian-app/Wardian/commit/9cfe2e2f07cfc8e129ac84644c24734ff9afe22a))
* **messaging:** bound carried reply continuation context ([#1728](https://github.com/wardian-app/Wardian/issues/1728)) ([04b7696](https://github.com/wardian-app/Wardian/commit/04b769676712bf0520606c168b59dd63d6409e9d))
* **messaging:** preserve native root task ownership ([#1816](https://github.com/wardian-app/Wardian/issues/1816)) ([362c261](https://github.com/wardian-app/Wardian/commit/362c2612e2bc114e2a33c310566808adb4bae680))
* **messaging:** require task receipts and fence session resets ([#1812](https://github.com/wardian-app/Wardian/issues/1812)) ([50da5ae](https://github.com/wardian-app/Wardian/commit/50da5ae5f1b3e9a4e49093f1d9ded9dbf5c5fa9f))
* **messaging:** wake idle agents for incoming peer messages ([#1694](https://github.com/wardian-app/Wardian/issues/1694)) ([46ab983](https://github.com/wardian-app/Wardian/commit/46ab9837469cfc1253c8c960f02c59fe55d160fd))
* **mock:** preserve first input during fresh session capture ([#1614](https://github.com/wardian-app/Wardian/issues/1614)) ([4224550](https://github.com/wardian-app/Wardian/commit/42245505760d89bf6f337fbd7b397cea506c9588))
* **native-e2e:** drain browser fixture HTTP connections ([#1625](https://github.com/wardian-app/Wardian/issues/1625)) ([cdb031c](https://github.com/wardian-app/Wardian/commit/cdb031c29a81395da735448e9d432b2f10d14c0d))
* **native:** use off mock agents and validate paired artifacts ([#1608](https://github.com/wardian-app/Wardian/issues/1608)) ([b1a89fe](https://github.com/wardian-app/Wardian/commit/b1a89fe9c5080c072793cf00d2d8022f8c3db8cc))
* **native:** validate home before acquiring harness lock ([#1619](https://github.com/wardian-app/Wardian/issues/1619)) ([b2a712b](https://github.com/wardian-app/Wardian/commit/b2a712bf2a1dd18363ff265113ca13616ab8190f))
* **opencode:** allow reading Wardian skills at their real path ([#1896](https://github.com/wardian-app/Wardian/issues/1896)) ([aa7d738](https://github.com/wardian-app/Wardian/commit/aa7d738667cabbc95542568895f498ef39cb9f8c))
* **pi:** bound bridge startup from actual child registration ([#1656](https://github.com/wardian-app/Wardian/issues/1656)) ([a886c9d](https://github.com/wardian-app/Wardian/commit/a886c9d327d83bcbaaff81727d5439b3ff84ef2f))
* **pi:** finish failed bridge startup before releasing ownership ([#1629](https://github.com/wardian-app/Wardian/issues/1629)) ([6b0d51d](https://github.com/wardian-app/Wardian/commit/6b0d51d3205a3588ef01ff67479637002571639f))
* **pi:** preserve pending identities until durable history ([#1644](https://github.com/wardian-app/Wardian/issues/1644)) ([687b3ab](https://github.com/wardian-app/Wardian/commit/687b3aba369b349e4c4f007cad425199023c1ce0))
* **pi:** recognize ready editors with unknown context usage ([#1647](https://github.com/wardian-app/Wardian/issues/1647)) ([ad332b0](https://github.com/wardian-app/Wardian/commit/ad332b01210103e2022eb65a37675183b186ca16))
* **pi:** report Pi's error for a failed headless turn ([#1894](https://github.com/wardian-app/Wardian/issues/1894)) ([2b0969b](https://github.com/wardian-app/Wardian/commit/2b0969ba1b68288b72956ddd8421db1c425b160a))
* **pi:** resume from saved project directory ([#1429](https://github.com/wardian-app/Wardian/issues/1429)) ([1227ad0](https://github.com/wardian-app/Wardian/commit/1227ad0d631d71509b686b9056661bb2ccd90ffe))
* preserve restored Codex status across roster publication ([#1468](https://github.com/wardian-app/Wardian/issues/1468)) ([82abf45](https://github.com/wardian-app/Wardian/commit/82abf45d141a4e8d4a51f080cdb8b0564468b8db))
* prevent agent rename lock-order stall ([#1437](https://github.com/wardian-app/Wardian/issues/1437)) ([78a0c2a](https://github.com/wardian-app/Wardian/commit/78a0c2a6e6bfcb5576090fdab1ed0f2c50750a73))
* prevent silent New Session archive failure ([#1412](https://github.com/wardian-app/Wardian/issues/1412)) ([f69e503](https://github.com/wardian-app/Wardian/commit/f69e5038ac61813f7c7a745132aa206043c733c7))
* **release:** serialize updater metadata publishing ([#1380](https://github.com/wardian-app/Wardian/issues/1380)) ([6581efc](https://github.com/wardian-app/Wardian/commit/6581efcf98880c2937989b6f688fbf87f9742e12))
* **remote:** keep chat HTTP errors in agent detail ([#1422](https://github.com/wardian-app/Wardian/issues/1422)) ([5944976](https://github.com/wardian-app/Wardian/commit/59449761323bbd09d6c8510aceab33522a29103d))
* **remote:** keep older Chat failures from disconnecting PWA ([#1770](https://github.com/wardian-app/Wardian/issues/1770)) ([e547a69](https://github.com/wardian-app/Wardian/commit/e547a69455c762f761be4d73852c0bec90e3735b))
* **remote:** keep the gateway listener out of child processes ([#1917](https://github.com/wardian-app/Wardian/issues/1917)) ([89c7e37](https://github.com/wardian-app/Wardian/commit/89c7e37cf7f2ac4dd818baaccfa9396a1a0153df))
* **remote:** own gateway listener and join app exit ([#1542](https://github.com/wardian-app/Wardian/issues/1542)) ([c3f431a](https://github.com/wardian-app/Wardian/commit/c3f431a3ae1ae86162ed3554ab525c7aef3560bb))
* **remote:** preserve device revocation across concurrent writes ([#1706](https://github.com/wardian-app/Wardian/issues/1706)) ([f1dcb01](https://github.com/wardian-app/Wardian/commit/f1dcb01f69e8ef8b6beec834c8d43e897e9687f0))
* **remote:** unify the mobile Chat composer ([#1780](https://github.com/wardian-app/Wardian/issues/1780)) ([a2a6676](https://github.com/wardian-app/Wardian/commit/a2a667603c4324baa6ef2e35c1bc998648143097))
* **restore:** validate inherited provider spawn lease ([#1481](https://github.com/wardian-app/Wardian/issues/1481)) ([c68e7fc](https://github.com/wardian-app/Wardian/commit/c68e7fca34abdcce4b624ed443fb8cb6d642f395))
* retry startup restore after clear lease ([#1828](https://github.com/wardian-app/Wardian/issues/1828)) ([bec9ead](https://github.com/wardian-app/Wardian/commit/bec9ead016592a1dc63c06b262f8f2cf40d2c0b9))
* **runtime:** claim one desktop owner per Wardian home ([#1544](https://github.com/wardian-app/Wardian/issues/1544)) ([e56e0e9](https://github.com/wardian-app/Wardian/commit/e56e0e9c681e9ee3ceda1a02586e0fe006b07120))
* **runtime:** recognize resumed Pi and OpenCode editors ([#1520](https://github.com/wardian-app/Wardian/issues/1520)) ([17a5eac](https://github.com/wardian-app/Wardian/commit/17a5eacb5741a22299b4164b57b801fddd619e2f))
* **security:** bump cross-spawn and ws past new npm audit advisories ([#1909](https://github.com/wardian-app/Wardian/issues/1909)) ([3384d71](https://github.com/wardian-app/Wardian/commit/3384d717a73ecde159ab08cb3996933f9428d155))
* **security:** repair Rust and npm dependency audits ([#1696](https://github.com/wardian-app/Wardian/issues/1696)) ([17dbd03](https://github.com/wardian-app/Wardian/commit/17dbd03f96a09ffe0def8949e46b62201d516136))
* **security:** update audited dependency pins ([#1522](https://github.com/wardian-app/Wardian/issues/1522)) ([8db0b93](https://github.com/wardian-app/Wardian/commit/8db0b93f76bc6ef7dfa4466b193c939a6c31d775))
* **settings:** keep remote access pairing layout readable ([#1748](https://github.com/wardian-app/Wardian/issues/1748)) ([60b23d0](https://github.com/wardian-app/Wardian/commit/60b23d0722a054e75975ec816564ea856feae900))
* **setup:** extract Windows ZIPs without PowerShell modules ([#1759](https://github.com/wardian-app/Wardian/issues/1759)) ([5f86dd9](https://github.com/wardian-app/Wardian/commit/5f86dd9267af5ff710c753f6e62aeac110064c36))
* **spawn:** allow audited abandonment of uncertain Codex attempts ([#1876](https://github.com/wardian-app/Wardian/issues/1876)) ([7ab8de0](https://github.com/wardian-app/Wardian/commit/7ab8de066044a98932f1e262d80a99b9109600f7))
* **spawn:** confirm ordinary Codex registration by saved resume identity ([#1878](https://github.com/wardian-app/Wardian/issues/1878)) ([cd8aa2f](https://github.com/wardian-app/Wardian/commit/cd8aa2f8e07212cfa5329e5fd6ee6087a31c09ca))
* **spawn:** recover Codex only from durable evidence ([#1835](https://github.com/wardian-app/Wardian/issues/1835)) ([fc38219](https://github.com/wardian-app/Wardian/commit/fc38219813271ab807ac93d2beea2be8f0de170a))
* **spawn:** recover proven saved Codex registrations ([#1892](https://github.com/wardian-app/Wardian/issues/1892)) ([de1347c](https://github.com/wardian-app/Wardian/commit/de1347c3d246327f6774c0750188f187057be406))
* **startup:** replay Claude completions under restore claims ([#1540](https://github.com/wardian-app/Wardian/issues/1540)) ([fc2fd8a](https://github.com/wardian-app/Wardian/commit/fc2fd8a5170eb6c6b3c7a2584748f1af170f2eff))
* **startup:** restore agents after automation ownership clears ([#1689](https://github.com/wardian-app/Wardian/issues/1689)) ([54e2070](https://github.com/wardian-app/Wardian/commit/54e2070bf5707d121fb354548d44b186c0b383fa))
* **startup:** retry restore after lifecycle lease expiry ([1c8db0c](https://github.com/wardian-app/Wardian/commit/1c8db0c8cf599a34675bd1a1c6252316263d07e2))
* **startup:** retry unresolved OpenCode readiness screen ([8769cc9](https://github.com/wardian-app/Wardian/commit/8769cc9919c95d807f62879bc099cc69414f396b))
* **telemetry:** keep the metrics tick off lifecycle gates and queue delivery ([#1498](https://github.com/wardian-app/Wardian/issues/1498)) ([a6aacb8](https://github.com/wardian-app/Wardian/commit/a6aacb89fb5a4de8b398aedd134ac6f5df25480d))
* **telemetry:** log each ingest source failure once instead of every pass ([#1501](https://github.com/wardian-app/Wardian/issues/1501)) ([6a04d80](https://github.com/wardian-app/Wardian/commit/6a04d80eed6dbad9dc427e98e42a61fca8dfc5fc))
* **telemetry:** reject stale terminal status snapshots ([#1476](https://github.com/wardian-app/Wardian/issues/1476)) ([e7f81e6](https://github.com/wardian-app/Wardian/commit/e7f81e6dae7a4be24d8ac9a7104e4017c2ac8336))
* **telemetry:** retain runtime resources across sampling gaps ([#1673](https://github.com/wardian-app/Wardian/issues/1673)) ([9bb3349](https://github.com/wardian-app/Wardian/commit/9bb3349a4cc837f084af76da7eba94ce4615eac0))
* **terminal:** answer the opening ConPTY handshake before rendering ([#1652](https://github.com/wardian-app/Wardian/issues/1652)) ([f9586bc](https://github.com/wardian-app/Wardian/commit/f9586bcd4ae019fa7e795b82d23c000887dcf1ac))
* **terminal:** dispose suspended presentations after close grace ([#1559](https://github.com/wardian-app/Wardian/issues/1559)) ([da95078](https://github.com/wardian-app/Wardian/commit/da95078deb9e37ee34f75da51e3b6fd151aed885))
* **terminal:** hold recovered reveal until activation ack ([#1719](https://github.com/wardian-app/Wardian/issues/1719)) ([ccb4dbc](https://github.com/wardian-app/Wardian/commit/ccb4dbcefb3184d5ebbeb4b60190c903ab215628))
* **terminal:** preserve active frame across resize ([#1562](https://github.com/wardian-app/Wardian/issues/1562)) ([0f0de87](https://github.com/wardian-app/Wardian/commit/0f0de873fee8b4cb01e0a8d511219bc9c3484ccb))
* **terminal:** preserve formatted snapshots across presentation sizes ([#1431](https://github.com/wardian-app/Wardian/issues/1431)) ([ac48dbe](https://github.com/wardian-app/Wardian/commit/ac48dbeebea941f04875467b1cbb88e90c8dbee0))
* **terminal:** preserve launch colors and recover viewport ownership ([#1548](https://github.com/wardian-app/Wardian/issues/1548)) ([757ced3](https://github.com/wardian-app/Wardian/commit/757ced378440176db60ecb30cb5dacefaa833af5))
* **terminal:** preserve shared event feed across async remounts ([#1613](https://github.com/wardian-app/Wardian/issues/1613)) ([690c1d0](https://github.com/wardian-app/Wardian/commit/690c1d0fbee2d41ada128f9e617eea589dec3a09))
* **terminal:** recover restored frames after fit instability ([#1524](https://github.com/wardian-app/Wardian/issues/1524)) ([3d94f1e](https://github.com/wardian-app/Wardian/commit/3d94f1e25f36e07f59ffe549d9d9e4d3fb93c282))
* **terminal:** reuse a current canonical fit when reopening a tab ([#1972](https://github.com/wardian-app/Wardian/issues/1972)) ([8d15ef2](https://github.com/wardian-app/Wardian/commit/8d15ef2183b09836bb94624032df385d73005506))
* **terminal:** settle a silent provider at the committed geometry ([#1499](https://github.com/wardian-app/Wardian/issues/1499)) ([4ebe939](https://github.com/wardian-app/Wardian/commit/4ebe939d77ffae5d6653b04376953b6946ab3a89))
* **test:** isolate compiler guard suite from Vitest ([#1721](https://github.com/wardian-app/Wardian/issues/1721)) ([8821ef4](https://github.com/wardian-app/Wardian/commit/8821ef4e48fcc2c76fb1dd2efd1d70db3d57009e))
* **test:** judge a re-timed test by its faster sample ([#1840](https://github.com/wardian-app/Wardian/issues/1840)) ([6793dbf](https://github.com/wardian-app/Wardian/commit/6793dbfe53656e358c4dbb76234e05c931f8be28))
* **test:** reuse existing shell in Git fallback fixture ([#1722](https://github.com/wardian-app/Wardian/issues/1722)) ([45cdd60](https://github.com/wardian-app/Wardian/commit/45cdd60e9440aa17800bb0759c716a0535862aed))
* **tooling:** protect compiler claim inputs ([#1610](https://github.com/wardian-app/Wardian/issues/1610)) ([3b50490](https://github.com/wardian-app/Wardian/commit/3b5049022fb5fd459f69fba610fbeaab316582da))
* **ui:** reveal roster selections without animation ([#1782](https://github.com/wardian-app/Wardian/issues/1782)) ([4585460](https://github.com/wardian-app/Wardian/commit/45854601bc033329423da9a8ba12d396ab5c8dd1))
* **workbench:** keep persistence off async executor threads ([#1574](https://github.com/wardian-app/Wardian/issues/1574)) ([b2ae25e](https://github.com/wardian-app/Wardian/commit/b2ae25eafc062c001a0aae1f2c15333e85cd3c85))
* **worktree:** resolve primary checkout and default branch ([#1747](https://github.com/wardian-app/Wardian/issues/1747)) ([2f8295c](https://github.com/wardian-app/Wardian/commit/2f8295ced969cfb9ee49e12895534d59600b9ee9))


### Performance

* **archive:** buffer JSONL serialization writes ([#1591](https://github.com/wardian-app/Wardian/issues/1591)) ([4f42743](https://github.com/wardian-app/Wardian/commit/4f42743209042ccf010896ea863b3763c72cd4c8))
* **build:** share bounded Rust cache across isolated worktrees ([#1588](https://github.com/wardian-app/Wardian/issues/1588)) ([45e6561](https://github.com/wardian-app/Wardian/commit/45e656108ebceb77509cee8d11de1bdd6a2a8b95))
* **chat:** reduce redundant archive adoption replay ([#1798](https://github.com/wardian-app/Wardian/issues/1798)) ([9d8231d](https://github.com/wardian-app/Wardian/commit/9d8231daf539494cac288282d89bc642a07ec5fd))
* **explorer:** render directory previews before full listings ([#1383](https://github.com/wardian-app/Wardian/issues/1383)) ([7e55340](https://github.com/wardian-app/Wardian/commit/7e5534092b2fb9b4e49dd87005e6478d1e10f114))
* **inbox:** reuse automation run summary snapshot ([#1486](https://github.com/wardian-app/Wardian/issues/1486)) ([7c4262e](https://github.com/wardian-app/Wardian/commit/7c4262ee2171993395e8df3090404135aa1928db))
* **memory:** bound startup recall selection ([#1419](https://github.com/wardian-app/Wardian/issues/1419)) ([739c5fe](https://github.com/wardian-app/Wardian/commit/739c5fe04b32ea0fc1dfe736c54dc5db7c4d315c))
* **telemetry:** attribute the status pass's time to its phases ([#1506](https://github.com/wardian-app/Wardian/issues/1506)) ([d402c71](https://github.com/wardian-app/Wardian/commit/d402c718dcee373114780091a819471f5c0c0e68))
* **telemetry:** bound how long a status pass waits for the process table ([#1503](https://github.com/wardian-app/Wardian/issues/1503)) ([fe50b25](https://github.com/wardian-app/Wardian/commit/fe50b2567152440e02f7412ad3a01e1c573cba39))
* **test:** budget Rust test time and batch chat projection activation ([#1833](https://github.com/wardian-app/Wardian/issues/1833)) ([a1bf4e3](https://github.com/wardian-app/Wardian/commit/a1bf4e31b7fb450aa681049164242be883a727f3))
* **zoom:** speed up Garden and Graph wheel navigation ([#1410](https://github.com/wardian-app/Wardian/issues/1410)) ([1422bc6](https://github.com/wardian-app/Wardian/commit/1422bc6e2b52f44d3eca3720b356b089adf8038b))


### Documentation

* **chat:** specify turn work presentation ([#1752](https://github.com/wardian-app/Wardian/issues/1752)) ([#1754](https://github.com/wardian-app/Wardian/issues/1754)) ([e3bc3fc](https://github.com/wardian-app/Wardian/commit/e3bc3fc7f6686cc255d90072069e3ae3e82a6d71))
* specify request-bound Claude approvals ([#1907](https://github.com/wardian-app/Wardian/issues/1907)) ([0932195](https://github.com/wardian-app/Wardian/commit/0932195c63df578e02ee0cdddedd0e8500e0974f))

## [0.6.1](https://github.com/wardian-app/Wardian/compare/v0.6.0...v0.6.1) (2026-09-18)


### Features

* **automation:** expose temporary worker lifecycle ([#1311](https://github.com/wardian-app/Wardian/issues/1311)) ([9e689fa](https://github.com/wardian-app/Wardian/commit/9e689fa60cb91a17ab1b02c2ba58bc984ed90c8e))
* **automations:** add selected-agent scope toggle ([#1276](https://github.com/wardian-app/Wardian/issues/1276)) ([492a726](https://github.com/wardian-app/Wardian/commit/492a7264614ef7a0eef3e9f13c9203950a2ebc6d)), closes [#1275](https://github.com/wardian-app/Wardian/issues/1275)
* **automations:** scope workflows to selected agents ([#1242](https://github.com/wardian-app/Wardian/issues/1242)) ([972aebd](https://github.com/wardian-app/Wardian/commit/972aebdc3d00cdb3b7d864dbd05f5ff6ef7af6ae))
* **ci:** mint the site refresh token from the release-dispatch App ([#1156](https://github.com/wardian-app/Wardian/issues/1156)) ([39d996c](https://github.com/wardian-app/Wardian/commit/39d996c896de2e5a4883ff325984889c851348e2))
* **docs:** capture the feature-site clips from the real app ([#1146](https://github.com/wardian-app/Wardian/issues/1146)) ([1845bec](https://github.com/wardian-app/Wardian/commit/1845bece8e8f8384ee3c34fcbc122de505a86783)), closes [#332](https://github.com/wardian-app/Wardian/issues/332)
* **docs:** make the garden clip required ([#1158](https://github.com/wardian-app/Wardian/issues/1158)) ([b7d5d30](https://github.com/wardian-app/Wardian/commit/b7d5d30657e95613488f54175f8c3cd2b18a036e))
* **garden:** unfold hierarchical cells with crisp Wardian details ([#1172](https://github.com/wardian-app/Wardian/issues/1172)) ([17b0265](https://github.com/wardian-app/Wardian/commit/17b026576adc97c9a80fc14a4ccfcffd59bbedbd))
* **library:** preview Markdown and clarify class contents ([#1221](https://github.com/wardian-app/Wardian/issues/1221)) ([f0143e0](https://github.com/wardian-app/Wardian/commit/f0143e03303b113c5568c35c9fc28ea30b7b5d89))
* unify agent settings updates across control paths ([#1357](https://github.com/wardian-app/Wardian/issues/1357)) ([df23378](https://github.com/wardian-app/Wardian/commit/df23378d4a217be87c8fadccf15ec468fcb19dd1))


### Bug Fixes

* **agents:** clarify subagent activity and attention counts ([#1331](https://github.com/wardian-app/Wardian/issues/1331)) ([02ba233](https://github.com/wardian-app/Wardian/commit/02ba2339d37a04b58b610daa2dbd4356bbc6faa1))
* **agents:** compact subagent activity indicators ([#1342](https://github.com/wardian-app/Wardian/issues/1342)) ([4cc77e4](https://github.com/wardian-app/Wardian/commit/4cc77e4c5cc3ab21c594e230bf7f327cfd6a8c1d))
* **agents:** show only active subagents and hide empty indicators ([#1351](https://github.com/wardian-app/Wardian/issues/1351)) ([ccccb59](https://github.com/wardian-app/Wardian/commit/ccccb59aaca69a06ef68da8841739e35b192a0b0))
* **antigravity:** paste multiline and long prompts into the editor ([#1198](https://github.com/wardian-app/Wardian/issues/1198)) ([8a41303](https://github.com/wardian-app/Wardian/commit/8a41303d58329ff4d09e75e6b6c2de4a8e8f47a0))
* **antigravity:** project native chat tools and provenance ([#1188](https://github.com/wardian-app/Wardian/issues/1188)) ([48dead4](https://github.com/wardian-app/Wardian/commit/48dead45b0bdb5a5d2681393f77d77375a999fb4))
* **antigravity:** restore tab-separated model discovery ([#1171](https://github.com/wardian-app/Wardian/issues/1171)) ([9b39f5d](https://github.com/wardian-app/Wardian/commit/9b39f5dcbaf9d917db67d19b276e82bbacf314bd))
* **archive:** bind initially unscoped OpenCode input echoes ([#1325](https://github.com/wardian-app/Wardian/issues/1325)) ([8739c7c](https://github.com/wardian-app/Wardian/commit/8739c7c80ad028608ce8f60f3fedec79a1588168))
* **archive:** recover fresh event appends after partial publication ([#1358](https://github.com/wardian-app/Wardian/issues/1358)) ([7e9e269](https://github.com/wardian-app/Wardian/commit/7e9e269aa8e3797dd13cc84052a6ce33c5033b8e))
* **automation:** preserve malformed session-close configuration ([#1353](https://github.com/wardian-app/Wardian/issues/1353)) ([71293be](https://github.com/wardian-app/Wardian/commit/71293be949b6b1563657577ec4d5de3131a10787))
* **automation:** replace Windows checkpoints with open readers ([#1186](https://github.com/wardian-app/Wardian/issues/1186)) ([5fcfa14](https://github.com/wardian-app/Wardian/commit/5fcfa143f5ec7e49a1e3093f3f62244c3c62cf08))
* **automations:** remove duplicate scope label ([#1338](https://github.com/wardian-app/Wardian/issues/1338)) ([8680995](https://github.com/wardian-app/Wardian/commit/86809959294a1a5fd7e9ef326aee113d5d342b49))
* **browser:** complete owned profile cleanup after close ([#1265](https://github.com/wardian-app/Wardian/issues/1265)) ([fd3c1a8](https://github.com/wardian-app/Wardian/commit/fd3c1a8e174b0469ff35d1302b2b50b9bd598b15))
* **browser:** restore popup opener after confirmed close ([#1312](https://github.com/wardian-app/Wardian/issues/1312)) ([d3f5031](https://github.com/wardian-app/Wardian/commit/d3f503102594d78d72cb0b413f3d1edf900021bf))
* **canvas:** speed up shared wheel zoom ([#1280](https://github.com/wardian-app/Wardian/issues/1280)) ([ef61845](https://github.com/wardian-app/Wardian/commit/ef61845ce8a03f431fe021b68437cbc8849b208e))
* **chat:** acquire provider logs forward ([#1253](https://github.com/wardian-app/Wardian/issues/1253)) ([7a3d04d](https://github.com/wardian-app/Wardian/commit/7a3d04d1be1a146f6bd173dbb2242fe88054d952))
* **chat:** classify explicit Codex user input ([#1248](https://github.com/wardian-app/Wardian/issues/1248)) ([6097948](https://github.com/wardian-app/Wardian/commit/60979484a39fea0451312880f85506f3d8ba3617))
* **chat:** keep Claude history synchronized ([#1144](https://github.com/wardian-app/Wardian/issues/1144)) ([d153c82](https://github.com/wardian-app/Wardian/commit/d153c82f18d263afb6e3268c1e6a6cf3e3ce8ec5))
* **chat:** keep copy actions in a stable side gutter ([#1349](https://github.com/wardian-app/Wardian/issues/1349)) ([43ad78d](https://github.com/wardian-app/Wardian/commit/43ad78d665a56a0f58982cc472b24cecac68501b))
* **chat:** preserve Claude provider provenance ([#1166](https://github.com/wardian-app/Wardian/issues/1166)) ([cd6ff34](https://github.com/wardian-app/Wardian/commit/cd6ff3406e81d982b47b6eb137fade5afb11ff58))
* **chat:** reconcile Codex human-input mirrors ([#1323](https://github.com/wardian-app/Wardian/issues/1323)) ([d9fd35c](https://github.com/wardian-app/Wardian/commit/d9fd35cf61e48364e8b9a4a68c35b5c8fcbd1dd7))
* **chat:** reconcile OpenCode generated local echoes ([#1316](https://github.com/wardian-app/Wardian/issues/1316)) ([f438cc3](https://github.com/wardian-app/Wardian/commit/f438cc364999db4cef0a24a561aa87d99c044c62))
* **chat:** recover stalled provider log capture ([#1375](https://github.com/wardian-app/Wardian/issues/1375)) ([36b3e84](https://github.com/wardian-app/Wardian/commit/36b3e84d866c98b4edfb564adfc9fb5ea3df57a9))
* **chat:** repair source-bound archive provenance and completed tools ([#1189](https://github.com/wardian-app/Wardian/issues/1189)) ([d0b7bac](https://github.com/wardian-app/Wardian/commit/d0b7bac86e03b59df7cf15e54199ad176b010b6e))
* **ci:** stop the site refresh deleting the phone screenshots ([#1154](https://github.com/wardian-app/Wardian/issues/1154)) ([add3f5d](https://github.com/wardian-app/Wardian/commit/add3f5dd8337147fa696172d42225bc1c3e87406))
* **claude:** load managed instructions without wrapper import consent ([#1181](https://github.com/wardian-app/Wardian/issues/1181)) ([d42af9f](https://github.com/wardian-app/Wardian/commit/d42af9fb6fc048a1adbd029d6b8ff0ccad0a0384))
* **claude:** normalize verbose headless result arrays ([#1243](https://github.com/wardian-app/Wardian/issues/1243)) ([cd936d1](https://github.com/wardian-app/Wardian/commit/cd936d171dbb4ba9eef7744b6cd47e848a25da26))
* **claude:** publish managed instructions on Windows long paths ([#1260](https://github.com/wardian-app/Wardian/issues/1260)) ([d36ed75](https://github.com/wardian-app/Wardian/commit/d36ed75e82516e732597ef8e208adca5db26d2ec))
* **codex:** attach without history hydration or cwd prompts ([#1271](https://github.com/wardian-app/Wardian/issues/1271)) ([5b31222](https://github.com/wardian-app/Wardian/commit/5b312224f40a6808b7c196cf6a2ae2ded9ffffdb))
* **codex:** avoid late Windows default-color replies ([#1217](https://github.com/wardian-app/Wardian/issues/1217)) ([4869bbc](https://github.com/wardian-app/Wardian/commit/4869bbc811f1f6bd0260337e8d88553be1231866))
* **codex:** deliver managed instructions independently of memory ([#1204](https://github.com/wardian-app/Wardian/issues/1204)) ([a790c10](https://github.com/wardian-app/Wardian/commit/a790c10ba4419525bb3966015e63806ca52daa60))
* **codex:** exclude startup context from prompt activity ([#1256](https://github.com/wardian-app/Wardian/issues/1256)) ([dba0836](https://github.com/wardian-app/Wardian/commit/dba0836ea0471d51dc67552ca9f556b5d644fd44))
* **codex:** publish managed MCP files on long Windows paths ([#1255](https://github.com/wardian-app/Wardian/issues/1255)) ([0b98850](https://github.com/wardian-app/Wardian/commit/0b98850021b4f72e4588b42e79b8c625378dddce))
* **codex:** recover abandoned startup sockets ([#1269](https://github.com/wardian-app/Wardian/issues/1269)) ([905ac9b](https://github.com/wardian-app/Wardian/commit/905ac9bd6a21fe2eb274f79f123a3732cb61ede8))
* **codex:** retry transient launch file sharing conflicts ([#1330](https://github.com/wardian-app/Wardian/issues/1330)) ([1155fd5](https://github.com/wardian-app/Wardian/commit/1155fd5b6ed1a578b13982887f2be253215e6f5e))
* **codex:** share one migrated thread index so agent spawns skip rollout migration ([#1327](https://github.com/wardian-app/Wardian/issues/1327)) ([a9f2182](https://github.com/wardian-app/Wardian/commit/a9f21828e756746a56fdfde65dcd8b7f20186220))
* deliver Codex messages through a shared stock runtime ([#1239](https://github.com/wardian-app/Wardian/issues/1239)) ([5094ed6](https://github.com/wardian-app/Wardian/commit/5094ed65b774b0f703de7021c3006be7a81b42af))
* **delivery:** prove Codex payload application from the canonical composer ([#1196](https://github.com/wardian-app/Wardian/issues/1196)) ([5654e6c](https://github.com/wardian-app/Wardian/commit/5654e6c595a2eae7b8c8a73d4f9fc2b2d96bf7c4))
* **deps:** upgrade rustls for RUSTSEC-2026-0285 ([#1333](https://github.com/wardian-app/Wardian/issues/1333)) ([e1fe6fc](https://github.com/wardian-app/Wardian/commit/e1fe6fc316afee805f938459f32be34857e20753))
* **docs:** complete screenshot capture on a cold dev server ([#1142](https://github.com/wardian-app/Wardian/issues/1142)) ([428a207](https://github.com/wardian-app/Wardian/commit/428a2072c511c0589ee0b2b93b39a79eb650f87c))
* expose fresh Codex onboarding before native attachment ([#1356](https://github.com/wardian-app/Wardian/issues/1356)) ([a7f5f50](https://github.com/wardian-app/Wardian/commit/a7f5f504d1754809a075c941263fb33c07cccd46))
* **garden:** hide terminal one-off run history ([#1278](https://github.com/wardian-app/Wardian/issues/1278)) ([36e274c](https://github.com/wardian-app/Wardian/commit/36e274c9383abf9a0d4e3c8426d8dc29a47fdfa3))
* **garden:** keep agent shells out of placement hit-testing ([#1252](https://github.com/wardian-app/Wardian/issues/1252)) ([0fb610c](https://github.com/wardian-app/Wardian/commit/0fb610c21c23e827b90fb2b0a0218e895e4122e5))
* **garden:** remove temporary provider box ([#1371](https://github.com/wardian-app/Wardian/issues/1371)) ([8c8058d](https://github.com/wardian-app/Wardian/commit/8c8058d2caa497d739c06791990b548755767e83))
* **garden:** spatialize agent automations ([#1299](https://github.com/wardian-app/Wardian/issues/1299)) ([2415c5f](https://github.com/wardian-app/Wardian/commit/2415c5fff4b853d231331e673f597d170a4507c9))
* **graph:** hide activity cap notice ([#1274](https://github.com/wardian-app/Wardian/issues/1274)) ([e7d3d67](https://github.com/wardian-app/Wardian/commit/e7d3d672b6007abd1f6794196caf49ec3997f9f4)), closes [#1273](https://github.com/wardian-app/Wardian/issues/1273)
* **inbox:** surface Codex and Claude questions as action needed ([#1368](https://github.com/wardian-app/Wardian/issues/1368)) ([dbddfac](https://github.com/wardian-app/Wardian/commit/dbddfac09e1155cd58e7aac29b6b6d65ea9d0340))
* **library:** show class instructions first ([#1335](https://github.com/wardian-app/Wardian/issues/1335)) ([4a4f52a](https://github.com/wardian-app/Wardian/commit/4a4f52ad743561588fccc9af46cfc4d4dfded7fe))
* **lifecycle:** preserve config updates during startup restoration ([#1203](https://github.com/wardian-app/Wardian/issues/1203)) ([e8b99e3](https://github.com/wardian-app/Wardian/commit/e8b99e33dbc2d7772c7f6f168e90d4319b5d61e4))
* **macos:** restore native traffic lights to top chrome ([#1360](https://github.com/wardian-app/Wardian/issues/1360)) ([272c904](https://github.com/wardian-app/Wardian/commit/272c9045f8e1534dbc9c7bf5aacd20cb08bee69d))
* **native:** isolate owned WebView profiles in driver capabilities ([#1291](https://github.com/wardian-app/Wardian/issues/1291)) ([3ff3508](https://github.com/wardian-app/Wardian/commit/3ff35084ca47ab372bbbb452b1709df3d0a0554f))
* **native:** preserve Windows build argv ([#1228](https://github.com/wardian-app/Wardian/issues/1228)) ([13c5aec](https://github.com/wardian-app/Wardian/commit/13c5aec1b808417ea0424745bc688b7736459809))
* **opencode:** avoid redundant Windows shell wrapper ([#1283](https://github.com/wardian-app/Wardian/issues/1283)) ([766a19a](https://github.com/wardian-app/Wardian/commit/766a19ab5ed275c6a4379cc2d6ba6d3f210bdadc))
* **opencode:** preserve headless prompts via stdin ([#1210](https://github.com/wardian-app/Wardian/issues/1210)) ([b049f08](https://github.com/wardian-app/Wardian/commit/b049f0858eb090cb0485340e9a251720e2957781))
* **opencode:** refresh chat from the effective provider data root ([#1173](https://github.com/wardian-app/Wardian/issues/1173)) ([1d31406](https://github.com/wardian-app/Wardian/commit/1d31406e55763ee5765061f709c1bfa46603337b))
* **opencode:** require native turn acceptance receipt ([#1195](https://github.com/wardian-app/Wardian/issues/1195)) ([7531e37](https://github.com/wardian-app/Wardian/commit/7531e37822ef1004c6f2df6ce2bb1075e9ff84a0))
* **opencode:** show native SQLite tool calls and results ([#1190](https://github.com/wardian-app/Wardian/issues/1190)) ([c614373](https://github.com/wardian-app/Wardian/commit/c614373f7126ab5d7189d5fa59dea6e468e92744))
* **pi:** preserve fresh transcript acquisition through session promotion ([#1319](https://github.com/wardian-app/Wardian/issues/1319)) ([c5d09e9](https://github.com/wardian-app/Wardian/commit/c5d09e90d9975748f00f0c56bed02c838c85b6d0))
* **pi:** preserve interactive receipts for fresh and resumed sessions ([#1320](https://github.com/wardian-app/Wardian/issues/1320)) ([b7b231f](https://github.com/wardian-app/Wardian/commit/b7b231f81a7b0dba3c00d482f967b9a8e4977998))
* **pi:** preserve native request entry provenance ([#1191](https://github.com/wardian-app/Wardian/issues/1191)) ([8d6969c](https://github.com/wardian-app/Wardian/commit/8d6969c5180cbb25971922642280d7e8230612c3))
* **pi:** recognize long workspace startup footer ([#1200](https://github.com/wardian-app/Wardian/issues/1200)) ([6a8f358](https://github.com/wardian-app/Wardian/commit/6a8f3585ada30989c764cd9fe3e8863c847ec316))
* preserve OpenCode incremental capture provenance ([#1313](https://github.com/wardian-app/Wardian/issues/1313)) ([c88cefc](https://github.com/wardian-app/Wardian/commit/c88cefcfbe8b881cccc053c052e75a6240c014b1))
* preserve provider terminal and chat link activation ([#1340](https://github.com/wardian-app/Wardian/issues/1340)) ([80fbe8c](https://github.com/wardian-app/Wardian/commit/80fbe8cf6c5e47a056479dc01944b93d98353ca2))
* **providers:** fence startup readiness to the current runtime ([#1187](https://github.com/wardian-app/Wardian/issues/1187)) ([9f0ca51](https://github.com/wardian-app/Wardian/commit/9f0ca51940257446388140293fde25fc04e90c50))
* **providers:** honor native transport arguments and answer semantics ([#1207](https://github.com/wardian-app/Wardian/issues/1207)) ([40750fe](https://github.com/wardian-app/Wardian/commit/40750fe177e2d52af90093013b9f2c6b0ca9b3d4))
* **qa:** compare package.json contract fields, not the whole manifest ([#1150](https://github.com/wardian-app/Wardian/issues/1150)) ([5f2b7a4](https://github.com/wardian-app/Wardian/commit/5f2b7a45a80dc82f1abb9e4598086fb92d8a04f6)), closes [#1149](https://github.com/wardian-app/Wardian/issues/1149)
* reconcile archived OpenCode native aliases ([#1321](https://github.com/wardian-app/Wardian/issues/1321)) ([42be531](https://github.com/wardian-app/Wardian/commit/42be5316aa590aaece657ea0fab7396765581605))
* **telemetry:** group subagent usage under parent agents ([#1372](https://github.com/wardian-app/Wardian/issues/1372)) ([90b54c6](https://github.com/wardian-app/Wardian/commit/90b54c62c77fbc09d1d04561287f9b9a3c2ab92e))
* **telemetry:** honor explicit Codex home ([#1309](https://github.com/wardian-app/Wardian/issues/1309)) ([b989729](https://github.com/wardian-app/Wardian/commit/b989729bd92c806497d47ff6c68c1ab6aa7aa6ce))
* **terminal:** display provider restoration failures ([#1267](https://github.com/wardian-app/Wardian/issues/1267)) ([b7a76e5](https://github.com/wardian-app/Wardian/commit/b7a76e5c49252ea55fa78a751cd2d8c5b05b2d3e))
* **terminal:** preserve composer effects and normalize provider cursors ([#1344](https://github.com/wardian-app/Wardian/issues/1344)) ([17643cf](https://github.com/wardian-app/Wardian/commit/17643cfd4db4851ba1f535c32bd5f1a14d14cde8))
* **terminal:** preserve history during snapshot replay ([#1213](https://github.com/wardian-app/Wardian/issues/1213)) ([7e96017](https://github.com/wardian-app/Wardian/commit/7e9601760c864ee62c60d2593fd5d3373f9aff44))
* **terminal:** protect remounted presentation ownership ([#1304](https://github.com/wardian-app/Wardian/issues/1304)) ([cdb557b](https://github.com/wardian-app/Wardian/commit/cdb557b7bf16ff9245758298422af7f35c357c91))
* **terminal:** remove CLI guide header link ([#1362](https://github.com/wardian-app/Wardian/issues/1362)) ([5b7be0a](https://github.com/wardian-app/Wardian/commit/5b7be0a9f9e33eede232817c8511aaccc0edcec1))
* **testing:** preserve supervisor ownership during conformance cleanup ([#1317](https://github.com/wardian-app/Wardian/issues/1317)) ([9d03382](https://github.com/wardian-app/Wardian/commit/9d03382a94848805b2c3fa89dedf3058b070e6f4))
* **windows:** alias long habitat working directories ([#1355](https://github.com/wardian-app/Wardian/issues/1355)) ([8395102](https://github.com/wardian-app/Wardian/commit/8395102563a4d4c67f77f407d5c10f89cfeb158a))
* **windows:** publish Codex launch files on long paths ([#1354](https://github.com/wardian-app/Wardian/issues/1354)) ([0ecbb6a](https://github.com/wardian-app/Wardian/commit/0ecbb6a289391d66b05c867799fcff603a78ddcc))


### Documentation

* require passing hosted CI before task completion ([#1346](https://github.com/wardian-app/Wardian/issues/1346)) ([13e652c](https://github.com/wardian-app/Wardian/commit/13e652c9c3a2dc5a05af42c8374ef7ebc49776d2))

## [0.6.0](https://github.com/wardian-app/Wardian/compare/v0.5.3...v0.6.0) (2026-09-05)


### ⚠ BREAKING CHANGES

* **cli:** make discovery and output agent-friendly ([#1122](https://github.com/wardian-app/Wardian/issues/1122))

### Features

* add agent file drag and drop ([#1022](https://github.com/wardian-app/Wardian/issues/1022)) ([9e232b1](https://github.com/wardian-app/Wardian/commit/9e232b1bb6f8dc568c2bb3529e34a651dc2bae07))
* **automation:** add file, webhook, and web-poll listener invokers ([#1134](https://github.com/wardian-app/Wardian/issues/1134)) ([e484699](https://github.com/wardian-app/Wardian/commit/e48469941c1a33e124ea2ebaefee00cf0bfe2d56))
* **automations:** add remote PWA monitor tracker ([#1099](https://github.com/wardian-app/Wardian/issues/1099)) ([5681652](https://github.com/wardian-app/Wardian/commit/5681652c6a8b01b76be81566d889c73389499ee3))
* **chat:** compress transcript and support pasted images ([#911](https://github.com/wardian-app/Wardian/issues/911)) ([7fe810c](https://github.com/wardian-app/Wardian/commit/7fe810cd2ffdc81eea40e86d21b756f0f0b4af97))
* **chat:** user bubbles, inline message actions, slash-command completion ([#940](https://github.com/wardian-app/Wardian/issues/940)) ([2388b3c](https://github.com/wardian-app/Wardian/commit/2388b3c91a1179ff7e9c012e8f3a873262663c49))
* **cli:** add Inbox read interface ([#1030](https://github.com/wardian-app/Wardian/issues/1030)) ([c62d2b3](https://github.com/wardian-app/Wardian/commit/c62d2b35eb7394cae4153ccef3a0d600b56931bf))
* **cli:** add live agent rename and guarded deletion ([#925](https://github.com/wardian-app/Wardian/issues/925)) ([f55bcff](https://github.com/wardian-app/Wardian/commit/f55bcffdd912b7a4424bc763d92ae4ebffda1f69))
* **cli:** make discovery and output agent-friendly ([#1122](https://github.com/wardian-app/Wardian/issues/1122)) ([69d9ce5](https://github.com/wardian-app/Wardian/commit/69d9ce54c15be9a54721c3bd73eeb45ea8ab3341))
* **dashboard:** add a per-provider activity strip ([#924](https://github.com/wardian-app/Wardian/issues/924)) ([9b73466](https://github.com/wardian-app/Wardian/commit/9b73466980a26dd0e12cc1fbcbb0581cc21549c8))
* expose Codex Approve for me setting ([#1115](https://github.com/wardian-app/Wardian/issues/1115)) ([1e43437](https://github.com/wardian-app/Wardian/commit/1e43437f7fa12c6a272fa218d454b4a170b139e1))
* **files:** polish Markdown and Monaco editing ([#1019](https://github.com/wardian-app/Wardian/issues/1019)) ([02ecbad](https://github.com/wardian-app/Wardian/commit/02ecbad3ccdd988dc079764ed8023ffdbe0d2733))
* **graph:** streamline scope and label controls ([#1136](https://github.com/wardian-app/Wardian/issues/1136)) ([4f0dfa2](https://github.com/wardian-app/Wardian/commit/4f0dfa21681877771eb6b3e82afc6b8019a098c3))
* make agent spawns addressable by default ([#1140](https://github.com/wardian-app/Wardian/issues/1140)) ([68afb09](https://github.com/wardian-app/Wardian/commit/68afb09c080b8a402980722ed0b726f5c3250d89))
* **memory:** add agent-owned startup recall ([#949](https://github.com/wardian-app/Wardian/issues/949)) ([b1bea97](https://github.com/wardian-app/Wardian/commit/b1bea970a024338886fa42b15f64684d2950729d))
* **orchestration:** add Wardian-owned native provider delivery ([#1028](https://github.com/wardian-app/Wardian/issues/1028)) ([09fe3f2](https://github.com/wardian-app/Wardian/commit/09fe3f280dc03b6e514f37230417822ab78462cb))
* **providers:** add Pi coding agent support ([#948](https://github.com/wardian-app/Wardian/issues/948)) ([9a0ea2c](https://github.com/wardian-app/Wardian/commit/9a0ea2c19a48fdf78c7a83bd750f469265a5ddc1))
* **remote:** add mobile Inbox triage ([#918](https://github.com/wardian-app/Wardian/issues/918)) ([ac40652](https://github.com/wardian-app/Wardian/commit/ac4065286ddcc72f9a31ee68e90c21e509516b34))
* **remote:** touch-first automation monitor (attention pagination) ([#1117](https://github.com/wardian-app/Wardian/issues/1117)) ([e469385](https://github.com/wardian-app/Wardian/commit/e46938508a440b59307d85d14d6ef70a52a05206))
* **settings:** make agent memory opt-in ([#1108](https://github.com/wardian-app/Wardian/issues/1108)) ([7899de8](https://github.com/wardian-app/Wardian/commit/7899de85e9eda1b11e62f59ec7d0bde8109f4a50))
* **sidebar:** prioritize agent configuration ([#1024](https://github.com/wardian-app/Wardian/issues/1024)) ([9ebc6ba](https://github.com/wardian-app/Wardian/commit/9ebc6bacb57f2181c061c7e0d0839e948209d4a3))
* **telemetry:** read pi session logs and count cache writes as work ([#976](https://github.com/wardian-app/Wardian/issues/976)) ([81d27be](https://github.com/wardian-app/Wardian/commit/81d27be93234d23e48bce9b67cd0f6e2d87a4c28))
* **topology:** route CLI mutations through the control plane (stage 1/3) ([#1035](https://github.com/wardian-app/Wardian/issues/1035)) ([d8fa683](https://github.com/wardian-app/Wardian/commit/d8fa6830b3a3f4efc4a3a26c90f9c279bbf38099))
* **watchlist:** smooth agent dragging and auto-scroll at list edges ([#958](https://github.com/wardian-app/Wardian/issues/958)) ([c6d3756](https://github.com/wardian-app/Wardian/commit/c6d37562c16ce326f0114e9440b13a52c4747c5e))


### Bug Fixes

* **agents:** enforce forced delete confirmation ([#945](https://github.com/wardian-app/Wardian/issues/945)) ([ba3e5ab](https://github.com/wardian-app/Wardian/commit/ba3e5aba943b43846d261976079f834c52931db2))
* bound collection-heavy resource surfaces ([#981](https://github.com/wardian-app/Wardian/issues/981)) ([3962c6f](https://github.com/wardian-app/Wardian/commit/3962c6f429b79fb50fad1ce314113e8b9244fc17))
* **browser:** make the surface's input, controls, and rendering real ([#962](https://github.com/wardian-app/Wardian/issues/962)) ([4ed4345](https://github.com/wardian-app/Wardian/commit/4ed4345b50dc2365642550b07585ba5b5607ce90))
* **browser:** present popups and answer the dialogs that froze the page ([#964](https://github.com/wardian-app/Wardian/issues/964)) ([01ab1a4](https://github.com/wardian-app/Wardian/commit/01ab1a480a189e08706b8e9c7786914ffd702a50))
* **chat:** deduplicate Codex attachment prompts ([#1129](https://github.com/wardian-app/Wardian/issues/1129)) ([e77fcaf](https://github.com/wardian-app/Wardian/commit/e77fcafcd5045cd03a8dd713eff2d1499f65c3f9))
* **chat:** hide mobile lifecycle-only events ([#983](https://github.com/wardian-app/Wardian/issues/983)) ([725b3aa](https://github.com/wardian-app/Wardian/commit/725b3aa79014641cae177c3a8d52293c3a80848d))
* **chat:** make the composer send button consistent ([#935](https://github.com/wardian-app/Wardian/issues/935)) ([43e84b7](https://github.com/wardian-app/Wardian/commit/43e84b726c5a6ab19c23fa49240822e486b5bebe))
* **chat:** mute empty desktop composer icon ([#971](https://github.com/wardian-app/Wardian/issues/971)) ([215f627](https://github.com/wardian-app/Wardian/commit/215f6275fce4407afd3d74510256b0b7a51cae4e))
* **chat:** remove provider launch cards from chat transcripts ([#932](https://github.com/wardian-app/Wardian/issues/932)) ([654108c](https://github.com/wardian-app/Wardian/commit/654108caa94992e588397fecf5b7efc6ece79db6))
* **chat:** scope memory events to active conversations ([#966](https://github.com/wardian-app/Wardian/issues/966)) ([620b6e2](https://github.com/wardian-app/Wardian/commit/620b6e2728120639f90421955bbd817181e4d937))
* **chat:** show actual tool calls in summaries ([#956](https://github.com/wardian-app/Wardian/issues/956)) ([643aed3](https://github.com/wardian-app/Wardian/commit/643aed34455f5f92495a8f6e711cd13f0787e6a4))
* **chat:** show newer exec tool calls in mobile work logs ([#990](https://github.com/wardian-app/Wardian/issues/990)) ([6fd4420](https://github.com/wardian-app/Wardian/commit/6fd44208bb78c793867fe839a9845af1d91b40b5))
* **chat:** unify transcript content width ([#1001](https://github.com/wardian-app/Wardian/issues/1001)) ([80af19c](https://github.com/wardian-app/Wardian/commit/80af19c7bb8c6dec2df10f834bfe1ba461e500c4))
* **ci:** repair security and E2E gates ([#1112](https://github.com/wardian-app/Wardian/issues/1112)) ([dcb9318](https://github.com/wardian-app/Wardian/commit/dcb93184c750d402695ebfa0045f429283665382))
* **cli:** reject invalid agent creation parameters ([#984](https://github.com/wardian-app/Wardian/issues/984)) ([5d04716](https://github.com/wardian-app/Wardian/commit/5d04716a5092c80aeb9d567ea1bcc88e295c8d12))
* **cli:** restore weekly schedule recurrence support ([#985](https://github.com/wardian-app/Wardian/issues/985)) ([90453ec](https://github.com/wardian-app/Wardian/commit/90453eca6a773e56d3107bb86b6163c4f018c4c5))
* **codex:** apply chat model and effort through the picker ([#947](https://github.com/wardian-app/Wardian/issues/947)) ([5b49458](https://github.com/wardian-app/Wardian/commit/5b4945868b8337c51d14412ac4a545a3078d017c))
* **codex:** expose native sessions and indexes ([#1067](https://github.com/wardian-app/Wardian/issues/1067)) ([36bf17c](https://github.com/wardian-app/Wardian/commit/36bf17c981697035e411a22bf37e15f0719ed010))
* **codex:** project native provider assets into Wardian agents ([#1116](https://github.com/wardian-app/Wardian/issues/1116)) ([a29721c](https://github.com/wardian-app/Wardian/commit/a29721c754a0841b852fd189f8eb5f4f71c0f5f7))
* **control:** stop snapshot endpoint lock serialization ([#1061](https://github.com/wardian-app/Wardian/issues/1061)) ([8a7ae57](https://github.com/wardian-app/Wardian/commit/8a7ae579857021843db4fa0206d29f2654887565))
* **conversations:** preserve provider input provenance ([#1013](https://github.com/wardian-app/Wardian/issues/1013)) ([1740acb](https://github.com/wardian-app/Wardian/commit/1740acb67b3ddb7fff15ef2bcdb546a6a45062e2))
* **delivery:** accept Codex cell-only paste repaints ([#1073](https://github.com/wardian-app/Wardian/issues/1073)) ([a7b1530](https://github.com/wardian-app/Wardian/commit/a7b15304e002c365f301968fc5beb158e3623cf5))
* **delivery:** prevent stalled Codex composers ([#1063](https://github.com/wardian-app/Wardian/issues/1063)) ([34ddf90](https://github.com/wardian-app/Wardian/commit/34ddf903d3f58d6c46f57d59773ac60cbbd631fc))
* **inbox:** lazy-load older history on scroll ([#936](https://github.com/wardian-app/Wardian/issues/936)) ([740101a](https://github.com/wardian-app/Wardian/commit/740101a777e9bb23c088a90ba59e688dcd7c1bf9))
* **inbox:** make desktop provider choices durable ([#922](https://github.com/wardian-app/Wardian/issues/922)) ([0a3fb4f](https://github.com/wardian-app/Wardian/commit/0a3fb4f2723b0bbcf432538b8af3217c9174ebd2))
* **inbox:** persist workflow triage state ([#980](https://github.com/wardian-app/Wardian/issues/980)) ([cfb4937](https://github.com/wardian-app/Wardian/commit/cfb49372e11033ec1a1509be597f76e90e7628a2))
* keep interrupted agents idle and queue chat input ([#999](https://github.com/wardian-app/Wardian/issues/999)) ([ffbcb20](https://github.com/wardian-app/Wardian/commit/ffbcb20bf70280cab257b45294d9538b58e09c23))
* **library:** fit automations section label ([#1126](https://github.com/wardian-app/Wardian/issues/1126)) ([65ce932](https://github.com/wardian-app/Wardian/commit/65ce932ebf69627cde8615d5bcc861aa0f9964cf))
* **memory:** resolve injected short ids ([#1025](https://github.com/wardian-app/Wardian/issues/1025)) ([716496d](https://github.com/wardian-app/Wardian/commit/716496dfe5683a06480c956f40c4ca9b3b57db36))
* **opencode:** resume identity guard, remote error detail, permission-prompt detection ([#930](https://github.com/wardian-app/Wardian/issues/930)) ([735b241](https://github.com/wardian-app/Wardian/commit/735b2417520f3b434cfe7a638dcd449299ee519d))
* preserve clone team topology relations ([#959](https://github.com/wardian-app/Wardian/issues/959)) ([fd7d03b](https://github.com/wardian-app/Wardian/commit/fd7d03b58aa6e245a26cfda41b631078877b3a22))
* prevent agent roster persistence loss ([#974](https://github.com/wardian-app/Wardian/issues/974)) ([40d5527](https://github.com/wardian-app/Wardian/commit/40d552737fb791f437a48d8c9b19e7c4d4edcaec))
* prevent desktop telemetry refresh pileups ([#988](https://github.com/wardian-app/Wardian/issues/988)) ([706eeb9](https://github.com/wardian-app/Wardian/commit/706eeb9c9fa43819c63aac133c1a24012b2c592a))
* **qa:** compare debt budgets against PR base ([#1060](https://github.com/wardian-app/Wardian/issues/1060)) ([d0aa465](https://github.com/wardian-app/Wardian/commit/d0aa46594342e360b69e8b6df1e5484be3ceba9d))
* **qa:** prevent lint policy budget bypass ([#1066](https://github.com/wardian-app/Wardian/issues/1066)) ([0ae5b57](https://github.com/wardian-app/Wardian/commit/0ae5b57a2229f7c98711d646b837be744748c6cc))
* **registry:** quarantine lost agent evidence ([#1070](https://github.com/wardian-app/Wardian/issues/1070)) ([839cb63](https://github.com/wardian-app/Wardian/commit/839cb63ff8b3f8de71e6cf75a36769a4852c9910))
* **remote:** clarify automation monitor statuses ([#1102](https://github.com/wardian-app/Wardian/issues/1102)) ([a054370](https://github.com/wardian-app/Wardian/commit/a054370e2e53a8b475ee03e2f0bab1dda4c20199))
* **remote:** distinguish stale pairing from desktop outages ([#955](https://github.com/wardian-app/Wardian/issues/955)) ([fee0ecb](https://github.com/wardian-app/Wardian/commit/fee0ecbed62c9f241038840974b469998e51b771))
* **remote:** preserve mobile chat actions and text selection ([#968](https://github.com/wardian-app/Wardian/issues/968)) ([d44512b](https://github.com/wardian-app/Wardian/commit/d44512be221b8c6621be25ec6eb28a0f13ef35fa))
* **remote:** prevent PWA startup stalls ([#1090](https://github.com/wardian-app/Wardian/issues/1090)) ([6972d0c](https://github.com/wardian-app/Wardian/commit/6972d0c7f131868447411f5c518739c2f912ef4d))
* **remote:** recover mobile PWA live sync ([#1107](https://github.com/wardian-app/Wardian/issues/1107)) ([f07981e](https://github.com/wardian-app/Wardian/commit/f07981e822e49b54f933251411ac8205ac05f4c5))
* repair cross-agent telemetry attribution ([#1118](https://github.com/wardian-app/Wardian/issues/1118)) ([cb57fa6](https://github.com/wardian-app/Wardian/commit/cb57fa6f3db11ca6a09288d0d0d6ea7ee0bc9180))
* retain telemetry facts with live providers ([#1109](https://github.com/wardian-app/Wardian/issues/1109)) ([87cf5f3](https://github.com/wardian-app/Wardian/commit/87cf5f3ee24a5c3c27c6c1cc33d8cee0a36431fe))
* **settings:** keep modal above split Workbench panes ([#1059](https://github.com/wardian-app/Wardian/issues/1059)) ([e88eb30](https://github.com/wardian-app/Wardian/commit/e88eb305e0902195dc7ab185d1799c78ec894808))
* start headless sessions for offline prompts ([#957](https://github.com/wardian-app/Wardian/issues/957)) ([8c6c44e](https://github.com/wardian-app/Wardian/commit/8c6c44ee81158eead926b2b251eb0a531cb86fe9))
* **telemetry:** avoid marker scans on provider PID churn ([#991](https://github.com/wardian-app/Wardian/issues/991)) ([b66ba85](https://github.com/wardian-app/Wardian/commit/b66ba8504e1ccde9d1b363321f793cc7e2414fb1))
* **telemetry:** bound state.db growth and compact facts ([#1091](https://github.com/wardian-app/Wardian/issues/1091)) ([3b12c01](https://github.com/wardian-app/Wardian/commit/3b12c018d91cb09fc9ee8b0cc07b073b1673d9dd))
* **telemetry:** dedupe source aliases before the legacy rewrite ([#1104](https://github.com/wardian-app/Wardian/issues/1104)) ([94b0446](https://github.com/wardian-app/Wardian/commit/94b04464999f860d3725f46e01abc45fcef37000))
* **telemetry:** restore Claude latest query timestamps ([#1096](https://github.com/wardian-app/Wardian/issues/1096)) ([5d014a9](https://github.com/wardian-app/Wardian/commit/5d014a97388d42a6f4d4842f98a3f09b5ea0188d))
* **terminal:** make provider URLs clickable ([#1119](https://github.com/wardian-app/Wardian/issues/1119)) ([6c6010a](https://github.com/wardian-app/Wardian/commit/6c6010ad5acdc0d14ca7eaa6ad477866737c2861))
* **test:** enforce reliable verification guardrails ([#1124](https://github.com/wardian-app/Wardian/issues/1124)) ([3aeab3c](https://github.com/wardian-app/Wardian/commit/3aeab3cc2fe052fe2d6f2ceacc6d3f36e4ac54ac))
* **titlebar:** hide telemetry and drag empty chrome ([#942](https://github.com/wardian-app/Wardian/issues/942)) ([54ce8a9](https://github.com/wardian-app/Wardian/commit/54ce8a94cf73e3582e8a1dee778cd2efe6003956))
* **ui:** standardize interactive cursors ([#913](https://github.com/wardian-app/Wardian/issues/913)) ([4f9c796](https://github.com/wardian-app/Wardian/commit/4f9c796f330a0368b6ee0b9f56814b50adf7a8b3))
* **watchlist:** compact agent roster presentation ([#1089](https://github.com/wardian-app/Wardian/issues/1089)) ([f784367](https://github.com/wardian-app/Wardian/commit/f784367396a9adf2211728f77e9a89ee7cb7b52e))
* **watchlist:** persist historical Last Queried telemetry ([#996](https://github.com/wardian-app/Wardian/issues/996)) ([8dd309a](https://github.com/wardian-app/Wardian/commit/8dd309a286933c32f301b28ab352c62f83153433))
* **window:** reduce minimize/restore stall ([#915](https://github.com/wardian-app/Wardian/issues/915)) ([86468aa](https://github.com/wardian-app/Wardian/commit/86468aaee6da91776171820d6914090e9ebe854c))
* **workbench:** clear zoomed pane boundaries ([#1093](https://github.com/wardian-app/Wardian/issues/1093)) ([6cdb195](https://github.com/wardian-app/Wardian/commit/6cdb195f2b803fae28d127b600ac9f3aadacbe6c))
* **workbench:** equalize tab widths ([#919](https://github.com/wardian-app/Wardian/issues/919)) ([c170473](https://github.com/wardian-app/Wardian/commit/c1704732e4f9bad47054b7ba671d498edf28e0f2))
* **workflows:** enforce runtime contracts ([#1031](https://github.com/wardian-app/Wardian/issues/1031)) ([3e525b3](https://github.com/wardian-app/Wardian/commit/3e525b3a8e2ba8bf2f52ecc5a825c0e14ef37900))


### Performance

* **remote:** reduce PWA initial load ([#1015](https://github.com/wardian-app/Wardian/issues/1015)) ([7137a7a](https://github.com/wardian-app/Wardian/commit/7137a7aeb9639c050b591c0db0b500f5f4339174))
* **runtime:** reduce recurring CPU and memory work ([#1114](https://github.com/wardian-app/Wardian/issues/1114)) ([14321aa](https://github.com/wardian-app/Wardian/commit/14321aa20218aaf7b9213eab29be62742d152002))
* **workbench:** cut tab and agent switching cost by ~32%, and take telemetry off the App render path ([#993](https://github.com/wardian-app/Wardian/issues/993)) ([01e7f93](https://github.com/wardian-app/Wardian/commit/01e7f93201ded9d027d3fc6063ee47c79971ac84))


### Documentation

* **agents:** consolidate AGENTS.md around rules ([#1087](https://github.com/wardian-app/Wardian/issues/1087)) ([4858881](https://github.com/wardian-app/Wardian/commit/4858881363192dd705224976f5b131720070dbd9))
* **agents:** forbid personal data in published GitHub content ([#1081](https://github.com/wardian-app/Wardian/issues/1081)) ([bd49b67](https://github.com/wardian-app/Wardian/commit/bd49b67f808b3daaf14a73f4977600e8584ff4af))
* **agents:** give review a termination criterion ([#1037](https://github.com/wardian-app/Wardian/issues/1037)) ([9e1f956](https://github.com/wardian-app/Wardian/commit/9e1f9566ad367408b3aa0eddf6f050c515554f1b))
* **agents:** require --body-file for multi-line GitHub CLI bodies ([#1072](https://github.com/wardian-app/Wardian/issues/1072)) ([59caef2](https://github.com/wardian-app/Wardian/commit/59caef2648794ed44d4d425bd4bdd8b92f444df3))
* **garden:** define semantic zoom composition ([#1097](https://github.com/wardian-app/Wardian/issues/1097)) ([a17eee5](https://github.com/wardian-app/Wardian/commit/a17eee50fcf31d536e0184964e6a3932458491b9))
* prefer autoreview for local review ([#1139](https://github.com/wardian-app/Wardian/issues/1139)) ([14ef30b](https://github.com/wardian-app/Wardian/commit/14ef30b6b3fac5629b0366e7a65f84a1cb27d6b0))
* **providers:** complete Pi documentation coverage ([#953](https://github.com/wardian-app/Wardian/issues/953)) ([66d6d9c](https://github.com/wardian-app/Wardian/commit/66d6d9c3e2a46c5b72a8c611b093bf17fbff84e0))
* **readme:** add Discord community link ([#998](https://github.com/wardian-app/Wardian/issues/998)) ([4338356](https://github.com/wardian-app/Wardian/commit/43383560f4680dbef79198e01850696fb602b634))
* **readme:** refresh Wardian demo GIF ([#1111](https://github.com/wardian-app/Wardian/issues/1111)) ([516c2a8](https://github.com/wardian-app/Wardian/commit/516c2a84385d62506de79e7781393ae0ce9abc52))
* **research:** correct ADE feature evidence ([#1062](https://github.com/wardian-app/Wardian/issues/1062)) ([1fdda69](https://github.com/wardian-app/Wardian/commit/1fdda69aca5eb2584a465416b336595333cb525d))

## [0.5.3](https://github.com/wardian-app/Wardian/compare/v0.5.2...v0.5.3) (2026-08-16)


### Features

* **browser:** add an agent-drivable browser surface ([#869](https://github.com/wardian-app/Wardian/issues/869)) ([6af790f](https://github.com/wardian-app/Wardian/commit/6af790f6c91c261461fc6207c327ab28cd0b7add))
* **browser:** open a new session on the workspace's dev server ([#880](https://github.com/wardian-app/Wardian/issues/880)) ([1f49bc4](https://github.com/wardian-app/Wardian/commit/1f49bc433ac36c0d36e03978079130a4366cd4e4))
* **browser:** phase 3 introspection — network, cookies, storage, downloads ([#874](https://github.com/wardian-app/Wardian/issues/874)) ([5a502d9](https://github.com/wardian-app/Wardian/commit/5a502d957d1ee958b13a8e65ce80846bfbccbbdf))
* **browser:** reopen a restored browser surface by itself ([#877](https://github.com/wardian-app/Wardian/issues/877)) ([e46263c](https://github.com/wardian-app/Wardian/commit/e46263c0af476abf8343d9e115db6dcd438542a9))
* **chat:** summarize what each turn changed ([#854](https://github.com/wardian-app/Wardian/issues/854)) ([8e5287c](https://github.com/wardian-app/Wardian/commit/8e5287c331bdeabc9d4de230f90cee225e47a965))
* **cli:** add workflow list discovery ([#852](https://github.com/wardian-app/Wardian/issues/852)) ([63dc2e5](https://github.com/wardian-app/Wardian/commit/63dc2e59b6356f9e6ace2511e518892ecb91096b))
* **garden:** draw agent workspace files as district terrain ([#887](https://github.com/wardian-app/Wardian/issues/887)) ([bff3da5](https://github.com/wardian-app/Wardian/commit/bff3da5296498da09555c0b7eba9061dc141210d))
* **telemetry:** habitat telemetry store, fleet-monitor Dashboard, and Analytics ([#906](https://github.com/wardian-app/Wardian/issues/906)) ([6520c26](https://github.com/wardian-app/Wardian/commit/6520c267d9128bab3a5fda723cbfef05c6f9079e))
* **workflows:** add schedule CLI parity ([#878](https://github.com/wardian-app/Wardian/issues/878)) ([593d283](https://github.com/wardian-app/Wardian/commit/593d283ffa049c2eedda4001c69eee989640c3b4))


### Bug Fixes

* **agents:** align advanced configuration with provider CLIs ([#896](https://github.com/wardian-app/Wardian/issues/896)) ([d2a6988](https://github.com/wardian-app/Wardian/commit/d2a6988245cd594317b0103511ac2a4c633ab920))
* **agents:** refresh runtime state on fresh resume ([#898](https://github.com/wardian-app/Wardian/issues/898)) ([7eb424b](https://github.com/wardian-app/Wardian/commit/7eb424b58a080c3d90cf84274c65e6023ef5beef))
* **chat:** compact composer and expose interrupt action ([#882](https://github.com/wardian-app/Wardian/issues/882)) ([dffafb6](https://github.com/wardian-app/Wardian/commit/dffafb6faf636e803b07af3d208068ee68ea0cb0))
* **chat:** polish composer model and file input ([#843](https://github.com/wardian-app/Wardian/issues/843)) ([016855f](https://github.com/wardian-app/Wardian/commit/016855f92c7b533c6ba81f7d83743913019e0f27))
* **chat:** polish in-chat change summary ([#892](https://github.com/wardian-app/Wardian/issues/892)) ([89963d4](https://github.com/wardian-app/Wardian/commit/89963d43e4f352011deb051043ca1506397502fe))
* **files:** unify file opening preferences ([#864](https://github.com/wardian-app/Wardian/issues/864)) ([6a3a05a](https://github.com/wardian-app/Wardian/commit/6a3a05ad774ea72b7dd2611ce45814ce786d199c))
* harden terminal recovery after foregrounding ([#847](https://github.com/wardian-app/Wardian/issues/847)) ([67f5183](https://github.com/wardian-app/Wardian/commit/67f51837ac46684ee53aa5541f85b3bf69809959))
* **inbox:** project workflow run events ([#899](https://github.com/wardian-app/Wardian/issues/899)) ([a92b4cb](https://github.com/wardian-app/Wardian/commit/a92b4cb345816158e2f2cd2406f4b1f37a74023e))
* **remote:** match mobile inbox card interactions ([#858](https://github.com/wardian-app/Wardian/issues/858)) ([e5233ba](https://github.com/wardian-app/Wardian/commit/e5233ba49df819f76be37e9441dc181885e4def8))
* **terminal:** preserve Codex history on owner resize ([#873](https://github.com/wardian-app/Wardian/issues/873)) ([dc8005d](https://github.com/wardian-app/Wardian/commit/dc8005d3f7c74af48c993724900b59aa1d6eaf00))
* **terminal:** preserve history through automatic ownership ([#856](https://github.com/wardian-app/Wardian/issues/856)) ([0a29f52](https://github.com/wardian-app/Wardian/commit/0a29f527bf6a23d4c77e530174ea3608972e6c64))
* **views:** unify Garden and Graph zoom ([#845](https://github.com/wardian-app/Wardian/issues/845)) ([32ae3dd](https://github.com/wardian-app/Wardian/commit/32ae3ddd50d4e19e9dd0d8eb37d894c3a08d17f3))
* **workbench:** compact file tabs ([#901](https://github.com/wardian-app/Wardian/issues/901)) ([e8e87c7](https://github.com/wardian-app/Wardian/commit/e8e87c730c06a8f240907fff02c2e5f2b3df8b93))
* **workbench:** remove duplicate tab list arrow ([#903](https://github.com/wardian-app/Wardian/issues/903)) ([447d51e](https://github.com/wardian-app/Wardian/commit/447d51e24f6a531f7a9af420689f7e3084efcc82))
* **workbench:** repair crowded tab overflow ([#891](https://github.com/wardian-app/Wardian/issues/891)) ([39b1bfa](https://github.com/wardian-app/Wardian/commit/39b1bfae0352b56411f8b2ca46f78790272566b3))
* **workbench:** stabilize standard tab sizing ([#909](https://github.com/wardian-app/Wardian/issues/909)) ([7390eeb](https://github.com/wardian-app/Wardian/commit/7390eeb02b4bc5ae00fd509250123df0dcd6fc4f))
* **workflows:** project temporary provider workspaces ([#897](https://github.com/wardian-app/Wardian/issues/897)) ([99437b0](https://github.com/wardian-app/Wardian/commit/99437b0aabe49ffbe62b9ad7d78427910eceaec9))


### Performance

* **workbench:** optimize full-surface agent scale ([#894](https://github.com/wardian-app/Wardian/issues/894)) ([d2a5099](https://github.com/wardian-app/Wardian/commit/d2a50995a889a0cd3483230c2075775e921fee8e))

## [0.5.2](https://github.com/wardian-app/Wardian/compare/v0.5.1...v0.5.2) (2026-08-04)


### Features

* **agents:** add optional purpose descriptions ([#774](https://github.com/wardian-app/Wardian/issues/774)) ([5bf84ac](https://github.com/wardian-app/Wardian/commit/5bf84ac367da5938e8ec1adc6b30c3d3a81ad68c))
* **agents:** add provider-aware model selection ([#824](https://github.com/wardian-app/Wardian/issues/824)) ([b3d2318](https://github.com/wardian-app/Wardian/commit/b3d231866466ecc94c1446cc3beaf5e42a403125))
* **changes:** add agent change review sidebar pane ([#809](https://github.com/wardian-app/Wardian/issues/809)) ([7cf418f](https://github.com/wardian-app/Wardian/commit/7cf418f0cea23c569dc6e34b923987bd799f9d91))
* **changes:** implement per-turn change snapshots (Phase 2) ([#825](https://github.com/wardian-app/Wardian/issues/825)) ([0579f4d](https://github.com/wardian-app/Wardian/commit/0579f4d077aa85931cc0efbc738c5aae74a64d41))
* **garden:** lay the Garden out on an explainable metric map ([#803](https://github.com/wardian-app/Wardian/issues/803)) ([dff4c7f](https://github.com/wardian-app/Wardian/commit/dff4c7fefc30ff3cb03a157e93e58d89d1121456))
* **graph:** show agent descriptions in inspector ([#835](https://github.com/wardian-app/Wardian/issues/835)) ([59ea934](https://github.com/wardian-app/Wardian/commit/59ea934a3250f4e2a36c2d9430e42e02d3bf8434))
* **onboarding:** guide first habitats through setup ([#836](https://github.com/wardian-app/Wardian/issues/836)) ([f2781f7](https://github.com/wardian-app/Wardian/commit/f2781f75c7623ab094d930e967e052f8a2b826f1))
* **workbench:** add keyboard navigation shortcuts ([#808](https://github.com/wardian-app/Wardian/issues/808)) ([3f8b67d](https://github.com/wardian-app/Wardian/commit/3f8b67ddcdafc93844feb0670da21dc491c4719d))
* **workflows:** bundle privacy-safe samples ([#776](https://github.com/wardian-app/Wardian/issues/776)) ([075c3c8](https://github.com/wardian-app/Wardian/commit/075c3c869381b37a150f57c98c924db99bf36c8e))


### Bug Fixes

* **agents:** polish provider model selection ([#832](https://github.com/wardian-app/Wardian/issues/832)) ([e706171](https://github.com/wardian-app/Wardian/commit/e706171b784a6de56f18dee2c75d7926425d354d))
* **build:** stabilize direct desktop builds ([#785](https://github.com/wardian-app/Wardian/issues/785)) ([a2e3f64](https://github.com/wardian-app/Wardian/commit/a2e3f642b9cb68cb2feca774c0edba136d55c188))
* **changes:** clarify review list rows ([#838](https://github.com/wardian-app/Wardian/issues/838)) ([d27ecee](https://github.com/wardian-app/Wardian/commit/d27ecee31f4ecc8e6db0793f47cfd630439af24c))
* **chat:** keep Codex work logs chronological ([#805](https://github.com/wardian-app/Wardian/issues/805)) ([8ceffc8](https://github.com/wardian-app/Wardian/commit/8ceffc8e0dd69b5423bf036537d1f85b3dfc6205))
* **chat:** reset sessions and add attachments ([#811](https://github.com/wardian-app/Wardian/issues/811)) ([e4b3646](https://github.com/wardian-app/Wardian/commit/e4b364646d977ad32a195268cc77ce0ae8a2ab55))
* **comms:** require provider receipts for mailbox delivery ([#813](https://github.com/wardian-app/Wardian/issues/813)) ([a1fb9da](https://github.com/wardian-app/Wardian/commit/a1fb9dac1131e2262ccf70ab201c8e30c4a7a572))
* **delivery:** restore Antigravity provider receipts ([#841](https://github.com/wardian-app/Wardian/issues/841)) ([f24ae00](https://github.com/wardian-app/Wardian/commit/f24ae00a59ae8e7c7ce89ba3c7b89e08e67f332c))
* **files:** keep workbench tabs visible during previews ([#790](https://github.com/wardian-app/Wardian/issues/790)) ([ca998c3](https://github.com/wardian-app/Wardian/commit/ca998c34ff762f757f35a522b7909b010f10fb3c))
* **files:** open Explorer files in a new tab with Ctrl-click ([#797](https://github.com/wardian-app/Wardian/issues/797)) ([9be0a24](https://github.com/wardian-app/Wardian/commit/9be0a2447d870d552c46e545dea3306fe5a97fb4))
* **frontend:** converge status and interaction conventions ([#779](https://github.com/wardian-app/Wardian/issues/779)) ([6ca5759](https://github.com/wardian-app/Wardian/commit/6ca5759bc6bc0fec5f33fddb1a68988819250ab3))
* **graph:** contain unmapped connection actions ([#830](https://github.com/wardian-app/Wardian/issues/830)) ([3b57c5d](https://github.com/wardian-app/Wardian/commit/3b57c5daa3f744a005c5d4f0eff8856903913108))
* **graph:** unify node and edge selection ([#815](https://github.com/wardian-app/Wardian/issues/815)) ([d368717](https://github.com/wardian-app/Wardian/commit/d368717db857edd2a7371a16549834eb19181dd5))
* **remote:** page mobile chat transcripts ([#793](https://github.com/wardian-app/Wardian/issues/793)) ([216a41a](https://github.com/wardian-app/Wardian/commit/216a41af8dea547e1420cf242902c9d1e55ad8cb))
* **remote:** share desktop inbox with mobile ([#822](https://github.com/wardian-app/Wardian/issues/822)) ([a04aa3b](https://github.com/wardian-app/Wardian/commit/a04aa3b60700526d9bc2b996011893166f2a9fe4))
* **terminal:** keep visible renderers updating ([#796](https://github.com/wardian-app/Wardian/issues/796)) ([ba177eb](https://github.com/wardian-app/Wardian/commit/ba177ebd3053bbcbc6414bd3e90cc3d481776b01))
* **terminal:** unify scrollback ownership ([#773](https://github.com/wardian-app/Wardian/issues/773)) ([070f1f4](https://github.com/wardian-app/Wardian/commit/070f1f4971e325408acfcc55e4be2fe7d14b68a3))
* **watchlist:** show most recent Last entry first ([#801](https://github.com/wardian-app/Wardian/issues/801)) ([2bac6d3](https://github.com/wardian-app/Wardian/commit/2bac6d3bbef59b1549b323697ded67bf98fc2ce2))
* **workflows:** resolve approval gates from Observe and Inbox ([#818](https://github.com/wardian-app/Wardian/issues/818)) ([41e1fd1](https://github.com/wardian-app/Wardian/commit/41e1fd1dffa1376a519e8a72fc84fdbff5273ae2))
* **workflows:** skip idle scheduler persistence ([#828](https://github.com/wardian-app/Wardian/issues/828)) ([7c101dd](https://github.com/wardian-app/Wardian/commit/7c101dd46a19f7d09394e1ea287baf934542ed7e))
* **workflows:** unblock Windows headless Codex shells ([#802](https://github.com/wardian-app/Wardian/issues/802)) ([c93cacd](https://github.com/wardian-app/Wardian/commit/c93cacd2bf168460564222e7cbec3b6018e55f5b))


### Documentation

* **contributing:** document CLI screenshot evidence ([#781](https://github.com/wardian-app/Wardian/issues/781)) ([5455d53](https://github.com/wardian-app/Wardian/commit/5455d53deff86211b67a6c0a1f5c269052e75163))
* **specs:** specify agent change snapshots (Phase 2) ([#820](https://github.com/wardian-app/Wardian/issues/820)) ([b2d72da](https://github.com/wardian-app/Wardian/commit/b2d72da1d1092984e7903f69478a6c8679c2990c))

## [0.5.1](https://github.com/wardian-app/Wardian/compare/v0.5.0...v0.5.1) (2026-07-27)


### Bug Fixes

* **macos:** repair native chrome and updater validation ([#771](https://github.com/wardian-app/Wardian/issues/771)) ([ee08a14](https://github.com/wardian-app/Wardian/commit/ee08a149f688dbf1e18920cf268991431d013993))
* **release:** assess notarized DMGs with primary-signature context ([#769](https://github.com/wardian-app/Wardian/issues/769)) ([f3dc60e](https://github.com/wardian-app/Wardian/commit/f3dc60e477c26e94d1e5b7eb8f4986aab89757a5))
* **release:** notarize final macOS DMG assets ([#766](https://github.com/wardian-app/Wardian/issues/766)) ([d2db4dc](https://github.com/wardian-app/Wardian/commit/d2db4dc7f3bb12f21fa4b14685709eb0797c6a87))

## [0.5.0](https://github.com/wardian-app/Wardian/compare/v0.4.3...v0.5.0) (2026-07-27)


### Features

* **ask:** support accountable multi-target requests ([#742](https://github.com/wardian-app/Wardian/issues/742)) ([f1cdcf7](https://github.com/wardian-app/Wardian/commit/f1cdcf795650ce727f0c6c174dacafd4f716d277))
* **cli:** add Library agent capabilities ([#664](https://github.com/wardian-app/Wardian/issues/664)) ([2a05580](https://github.com/wardian-app/Wardian/commit/2a0558089db384f15d2684af4fd60c75a876491f))
* **files:** add secure editor and artifact lifecycle ([#673](https://github.com/wardian-app/Wardian/issues/673)) ([dbd80fe](https://github.com/wardian-app/Wardian/commit/dbd80feb78011ea9cc4677b5cf82e3a55237af6c))
* **inbox:** add durable agent notifications ([#710](https://github.com/wardian-app/Wardian/issues/710)) ([e6748e8](https://github.com/wardian-app/Wardian/commit/e6748e8132ff2821806b1641693c3ee637794cf1))
* **onboarding:** add dismissible contextual guidance ([#736](https://github.com/wardian-app/Wardian/issues/736)) ([9a14f3f](https://github.com/wardian-app/Wardian/commit/9a14f3fe2a0eff2d67c468f9c519eed4cb3d5241))
* **updates:** surface available releases during normal use ([#747](https://github.com/wardian-app/Wardian/issues/747)) ([d84f79b](https://github.com/wardian-app/Wardian/commit/d84f79b198b1d1609625a3c808c0e74406919717))
* **workbench:** replace fixed navigation with restorable surface tabs ([#667](https://github.com/wardian-app/Wardian/issues/667)) ([3aa0f56](https://github.com/wardian-app/Wardian/commit/3aa0f5633547f03c9d6cedc15b121e8c127813c8))
* **workbench:** reuse existing Agents view ([#741](https://github.com/wardian-app/Wardian/issues/741)) ([567258c](https://github.com/wardian-app/Wardian/commit/567258cfa884f7d0f2201afb5a744d51bf0e214a))
* **workflows:** add adaptive monitor cards ([#672](https://github.com/wardian-app/Wardian/issues/672)) ([1e3e5d2](https://github.com/wardian-app/Wardian/commit/1e3e5d25151c8755c707e5b2bcb24d306b57cdfc))


### Bug Fixes

* **agent:** distinguish restart from destructive deletion ([#733](https://github.com/wardian-app/Wardian/issues/733)) ([94108cf](https://github.com/wardian-app/Wardian/commit/94108cf37916303794e36994b695ffd8293b59e8))
* **agents:** create clear sessions without bootstrap prompts ([#694](https://github.com/wardian-app/Wardian/issues/694)) ([6f1a064](https://github.com/wardian-app/Wardian/commit/6f1a064f6a49d654470edf40b185cab8d73a91b5))
* **agents:** distinguish new provider sessions ([#753](https://github.com/wardian-app/Wardian/issues/753)) ([157691f](https://github.com/wardian-app/Wardian/commit/157691f646dd5f8d4bcad52ad094141ef011b9a4))
* **antigravity:** recover SQLite conversation history ([#751](https://github.com/wardian-app/Wardian/issues/751)) ([741cb01](https://github.com/wardian-app/Wardian/commit/741cb014f33706823fcacdf4f3178a099a25654a))
* **build:** isolate worktree Rust targets ([#704](https://github.com/wardian-app/Wardian/issues/704)) ([656ee4b](https://github.com/wardian-app/Wardian/commit/656ee4be3820f536dd1f59006121cb5c04290a3f))
* **chat:** deduplicate Codex final messages ([#755](https://github.com/wardian-app/Wardian/issues/755)) ([b1bea6d](https://github.com/wardian-app/Wardian/commit/b1bea6d6a87a33b5f0bcbb656c06234f511bda23))
* **codex:** preserve per-agent plugin pass-through ([#678](https://github.com/wardian-app/Wardian/issues/678)) ([83de585](https://github.com/wardian-app/Wardian/commit/83de585b005416c7e42a7297c96f259860ae5105))
* **context-menu:** anchor menus to cursor ([#687](https://github.com/wardian-app/Wardian/issues/687)) ([71bbdee](https://github.com/wardian-app/Wardian/commit/71bbdeed94aac82739904ab0f43c770348ac3049))
* **deps:** remediate security advisories ([#685](https://github.com/wardian-app/Wardian/issues/685)) ([99fd7a9](https://github.com/wardian-app/Wardian/commit/99fd7a94492f0686b39a15756ecf08b844d6be8f))
* **git:** target worktree deletion by source ([#697](https://github.com/wardian-app/Wardian/issues/697)) ([decb800](https://github.com/wardian-app/Wardian/commit/decb8006108e211108cc29de41559cda5647a8f7))
* **graph:** reconcile dangling topology references ([#737](https://github.com/wardian-app/Wardian/issues/737)) ([94d620e](https://github.com/wardian-app/Wardian/commit/94d620e1b5aad8acb9976b212d87d9708681f20d))
* **graph:** smooth zoom in split panes ([#699](https://github.com/wardian-app/Wardian/issues/699)) ([3f243ef](https://github.com/wardian-app/Wardian/commit/3f243efae37bffe4a79f06cbf788ad8996a2dc55))
* **headless:** harden offline provider execution ([#745](https://github.com/wardian-app/Wardian/issues/745)) ([0306e83](https://github.com/wardian-app/Wardian/commit/0306e83925fae2240cdb65f5ed6ac1150ab87759))
* **macos:** integrate native window chrome ([#713](https://github.com/wardian-app/Wardian/issues/713)) ([e0800e3](https://github.com/wardian-app/Wardian/commit/e0800e3dea7163ead912d7055e29cac0bbcb3cf5))
* **queue:** restore unread badge on Workbench tab ([#683](https://github.com/wardian-app/Wardian/issues/683)) ([02c7523](https://github.com/wardian-app/Wardian/commit/02c7523af131ad2087c2fcdfcf86cc75a4230e5f))
* **release:** sign and notarize macOS artifacts ([#714](https://github.com/wardian-app/Wardian/issues/714)) ([82b438e](https://github.com/wardian-app/Wardian/commit/82b438e321ce8ba517c3aeeeea267e3c152b93bd))
* **release:** sign embedded macOS CLI resource ([#716](https://github.com/wardian-app/Wardian/issues/716)) ([594d4a8](https://github.com/wardian-app/Wardian/commit/594d4a83d6b24b07568367110f81c6808f219c63))
* **remote:** activate mobile terminal implicitly ([#702](https://github.com/wardian-app/Wardian/issues/702)) ([04d14d4](https://github.com/wardian-app/Wardian/commit/04d14d4420c35c0c983dc5ef433a5d5bd86d1921))
* **remote:** preserve terminal scrollback across snapshot recovery ([#761](https://github.com/wardian-app/Wardian/issues/761)) ([87bf312](https://github.com/wardian-app/Wardian/commit/87bf312623620e3108e33ff60669bf6da0c90751))
* **security:** enforce provider session identity provenance ([#674](https://github.com/wardian-app/Wardian/issues/674)) ([163cb3d](https://github.com/wardian-app/Wardian/commit/163cb3d23e121e0fca1226ef16ae4b0d41c0188b))
* **settings:** dim titlebar behind settings modal ([#706](https://github.com/wardian-app/Wardian/issues/706)) ([8d51ea1](https://github.com/wardian-app/Wardian/commit/8d51ea1b7c93006b411ad10b98fc2f66687ba06e))
* **terminal:** preserve scrollback across snapshots ([#708](https://github.com/wardian-app/Wardian/issues/708)) ([4b52269](https://github.com/wardian-app/Wardian/commit/4b52269391bdcbe0d620e0db862dd3fc0d427f03))
* **terminal:** restore regular OpenCode interactions ([#660](https://github.com/wardian-app/Wardian/issues/660)) ([340f7f5](https://github.com/wardian-app/Wardian/commit/340f7f563533a2181cd5cda1ad7811edeb77b41e))
* **terminal:** resync streams after app foreground ([#759](https://github.com/wardian-app/Wardian/issues/759)) ([28dd9b5](https://github.com/wardian-app/Wardian/commit/28dd9b5dd9a72bc4b0097d9a9acc7ca51848fd66))
* **terminal:** retain snapshot scrollback across card geometry ([#734](https://github.com/wardian-app/Wardian/issues/734)) ([8f434c2](https://github.com/wardian-app/Wardian/commit/8f434c2188fcca1fa0c2e554b402f2319ade6c57))
* **terminal:** suppress fragmented Codex color probes ([#718](https://github.com/wardian-app/Wardian/issues/718)) ([2a6a500](https://github.com/wardian-app/Wardian/commit/2a6a50077a8d52aa6c9b82802983a8acdb1aba6b))
* **watchlist:** preserve collapse state across restarts ([#689](https://github.com/wardian-app/Wardian/issues/689)) ([97025fc](https://github.com/wardian-app/Wardian/commit/97025fc266534768cb72836f0886065e730769b2))
* **watchlist:** reveal agents on single click ([#721](https://github.com/wardian-app/Wardian/issues/721)) ([6c7f1da](https://github.com/wardian-app/Wardian/commit/6c7f1da5605b18a2d4e68d48fab08a268b99ad3b))
* **workbench:** reveal Agents view from zoomed panes ([#744](https://github.com/wardian-app/Wardian/issues/744)) ([cf7f55c](https://github.com/wardian-app/Wardian/commit/cf7f55c696412e9438c0d725268162055ab76b5f))
* **worktrees:** isolate Node dependencies by lockfile ([#749](https://github.com/wardian-app/Wardian/issues/749)) ([c7b9341](https://github.com/wardian-app/Wardian/commit/c7b9341e2bcfcfdc884e7b69146608e3d5ee945c))
* **worktrees:** restore force deletion and branch reuse ([#740](https://github.com/wardian-app/Wardian/issues/740)) ([10b8737](https://github.com/wardian-app/Wardian/commit/10b8737810662090cd0d2609e29d71ec8488d30b))


### Performance

* **build:** speed up repeated local release builds ([#757](https://github.com/wardian-app/Wardian/issues/757)) ([aa63cd3](https://github.com/wardian-app/Wardian/commit/aa63cd35dc91d8439feb6ad437e8197219f392de))


### Documentation

* frame durable agent work ([#670](https://github.com/wardian-app/Wardian/issues/670)) ([1a2ca70](https://github.com/wardian-app/Wardian/commit/1a2ca708f2a88aef4de42c5eb92c8f7c1edd8aba))
* improve navigation and explain core concepts ([#722](https://github.com/wardian-app/Wardian/issues/722)) ([408db57](https://github.com/wardian-app/Wardian/commit/408db575545edc155a1df87c2c3dcb570410c98b))
* refresh roadmap and post-0.4 docs ([#662](https://github.com/wardian-app/Wardian/issues/662)) ([bbf50b1](https://github.com/wardian-app/Wardian/commit/bbf50b1060df9962ab571a4fe3c02b7c2d7c4430))


### Miscellaneous

* **release:** request 0.5.0 ([#764](https://github.com/wardian-app/Wardian/issues/764)) ([cf6de6f](https://github.com/wardian-app/Wardian/commit/cf6de6f6c7a16b7511fbd8c092a029ba68e3bf9d))

## [0.4.3](https://github.com/wardian-app/Wardian/compare/v0.4.2...v0.4.3) (2026-07-08)


### Features

* **agents:** add per-agent conversation logging ([#616](https://github.com/wardian-app/Wardian/issues/616)) ([31fe142](https://github.com/wardian-app/Wardian/commit/31fe142814f4ae4dadafa1bf92cbde2ff741d733))
* **cli:** add graph topology CLI ([#635](https://github.com/wardian-app/Wardian/issues/635)) ([9a57042](https://github.com/wardian-app/Wardian/commit/9a57042a4af4b5e6043ad493e3511ac44fb395a4))
* **cli:** add team and watchlist writes ([#639](https://github.com/wardian-app/Wardian/issues/639)) ([bbb6cfc](https://github.com/wardian-app/Wardian/commit/bbb6cfc0ec46d9dadf09e8cc7bfe84abfbf6065f))
* **codex:** add workspace trust setting ([#628](https://github.com/wardian-app/Wardian/issues/628)) ([4d6e00e](https://github.com/wardian-app/Wardian/commit/4d6e00ecd15cec93f6526e61055a0c67f07e7be5))
* **explorer:** open root in external app ([#647](https://github.com/wardian-app/Wardian/issues/647)) ([ae284d5](https://github.com/wardian-app/Wardian/commit/ae284d533e32b07998d8103b012bc146db5c7501))
* **git:** expand source control parity ([#606](https://github.com/wardian-app/Wardian/issues/606)) ([aa72a8a](https://github.com/wardian-app/Wardian/commit/aa72a8a9da4b9d2bc6e114954628d539af8ad978))
* **graph:** communication topology control surface ([#610](https://github.com/wardian-app/Wardian/issues/610)) ([#629](https://github.com/wardian-app/Wardian/issues/629)) ([0320143](https://github.com/wardian-app/Wardian/commit/032014392e5ed454400196a581d39beb8f2e35ee))
* **library:** unified rail/list/detail library with classes, workflow blueprints, and native junction deploys ([#651](https://github.com/wardian-app/Wardian/issues/651)) ([49f6d2c](https://github.com/wardian-app/Wardian/commit/49f6d2cb5327bba71151f31679ae3e9577e61eb7))
* **remote:** add mobile settings panel ([#612](https://github.com/wardian-app/Wardian/issues/612)) ([5d436f5](https://github.com/wardian-app/Wardian/commit/5d436f59118f52d4941288ce140b9b7281679986))


### Bug Fixes

* **agent:** clean deleted agent references ([#641](https://github.com/wardian-app/Wardian/issues/641)) ([c6bf963](https://github.com/wardian-app/Wardian/commit/c6bf9638e13ee4a548921b4540f564fb3801eff9))
* **chat:** stabilize chat mode transcript views ([#614](https://github.com/wardian-app/Wardian/issues/614)) ([98eb4d9](https://github.com/wardian-app/Wardian/commit/98eb4d9e88216e4576d2d31b9d559e5cb86d6444))
* **claude:** preserve native terminal scrollback ([#620](https://github.com/wardian-app/Wardian/issues/620)) ([47f8838](https://github.com/wardian-app/Wardian/commit/47f88381b5d6eb7fdd475a0a1df2d5152cc7f8a4))
* **codex:** trust projected homes for existing agents ([#646](https://github.com/wardian-app/Wardian/issues/646)) ([cf1174f](https://github.com/wardian-app/Wardian/commit/cf1174ffba5227ee4bf5736a1af6bf6101a328e7))
* **conversations:** derive request-indexed turns ([#599](https://github.com/wardian-app/Wardian/issues/599)) ([beb0ceb](https://github.com/wardian-app/Wardian/commit/beb0ceb0614e765c0a4d77c7e38acddfc0261b62))
* **opencode:** preserve live TUI status over log errors ([#655](https://github.com/wardian-app/Wardian/issues/655)) ([c69ab90](https://github.com/wardian-app/Wardian/commit/c69ab90e4bce7cfe00236d40e5678871461931a0))
* **remote:** handle mobile PWA back swipe ([#608](https://github.com/wardian-app/Wardian/issues/608)) ([d788845](https://github.com/wardian-app/Wardian/commit/d7888457385d3b724a5057a913114f1346f6d117))
* **terminal:** align OpenCode mouse input behavior ([#631](https://github.com/wardian-app/Wardian/issues/631)) ([779033c](https://github.com/wardian-app/Wardian/commit/779033c0dd738ed4cb6a68311f125af87c607824))
* **terminal:** fill agent terminal row grid ([#658](https://github.com/wardian-app/Wardian/issues/658)) ([733cdf9](https://github.com/wardian-app/Wardian/commit/733cdf98214e84d8caa0c9479cd30973bef3cd9b))
* **terminal:** filter opencode mouse motion input ([#618](https://github.com/wardian-app/Wardian/issues/618)) ([4b0d7f8](https://github.com/wardian-app/Wardian/commit/4b0d7f84c6178453ad22e98fcb3bf251a09901c6))
* **terminal:** log Windows ConPTY runtime diagnostics ([#624](https://github.com/wardian-app/Wardian/issues/624)) ([1e2327e](https://github.com/wardian-app/Wardian/commit/1e2327eea773a34e000d42d1f240ee166e0cc00e))
* **terminal:** open wrapped links reliably ([#600](https://github.com/wardian-app/Wardian/issues/600)) ([916bc4b](https://github.com/wardian-app/Wardian/commit/916bc4b76ed635557caa31ecec0b7363ac7770d3))
* **terminal:** preserve OpenCode text selection ([#653](https://github.com/wardian-app/Wardian/issues/653)) ([381e4b4](https://github.com/wardian-app/Wardian/commit/381e4b43b11fe18bced4175d9bba41d9ef11ede9))
* **terminal:** serialize native PTY resizes ([#604](https://github.com/wardian-app/Wardian/issues/604)) ([456fcb3](https://github.com/wardian-app/Wardian/commit/456fcb31ac368d8d2609f29f2bae50948c362427))
* **tests:** wait for custom clone modal readiness ([#595](https://github.com/wardian-app/Wardian/issues/595)) ([14dc477](https://github.com/wardian-app/Wardian/commit/14dc477b24ed2b1ef2d881fd1fb21944d26befd6))
* **topology:** persist deleted team-seeded edges ([#634](https://github.com/wardian-app/Wardian/issues/634)) ([1cd5f95](https://github.com/wardian-app/Wardian/commit/1cd5f95d8d75692a9c0b6d00ff23ec5936b10b5c))
* **watchlist:** preserve individual membership during restore ([#626](https://github.com/wardian-app/Wardian/issues/626)) ([4cc9606](https://github.com/wardian-app/Wardian/commit/4cc96066e4180943b7e0bfad57ac2ed31f0b76d6))
* **workflows:** bound launch dialog height ([#622](https://github.com/wardian-app/Wardian/issues/622)) ([58b4aec](https://github.com/wardian-app/Wardian/commit/58b4aec724824cf713b99cea03a333f81ec8a2d1))
* **workflows:** persist scheduled launch failures ([#657](https://github.com/wardian-app/Wardian/issues/657)) ([99b47ba](https://github.com/wardian-app/Wardian/commit/99b47bad4ea386ef297d27b918dc83b7db17a04e))
* **workflows:** stabilize monitor history triage ([#637](https://github.com/wardian-app/Wardian/issues/637)) ([661b634](https://github.com/wardian-app/Wardian/commit/661b6343680d3f71110cf4504186321301350489))


### Documentation

* reposition Wardian around habitat language ([#615](https://github.com/wardian-app/Wardian/issues/615)) ([235daad](https://github.com/wardian-app/Wardian/commit/235daad7c18dc78aa41f752ca2a346a20c8e1fd9))

## [0.4.2](https://github.com/wardian-app/Wardian/compare/v0.4.1...v0.4.2) (2026-06-25)


### Features

* **comms:** add durable provider-native delivery ([#528](https://github.com/wardian-app/Wardian/issues/528)) ([1c834e5](https://github.com/wardian-app/Wardian/commit/1c834e52fed065e906299c916cdde228d178df98))
* **conversations:** preserve agent-owned conversation archives ([#567](https://github.com/wardian-app/Wardian/issues/567)) ([cd306dd](https://github.com/wardian-app/Wardian/commit/cd306dd91c1d8e4aada3fe6ae46ac9376ecd1831))
* **garden:** preliminary spatial Garden canvas ([#573](https://github.com/wardian-app/Wardian/issues/573)) ([247fdac](https://github.com/wardian-app/Wardian/commit/247fdace7f110701dac3a25a8c02f0beb3db1877))
* **remote:** bring mobile PWA agent interactions to parity ([#575](https://github.com/wardian-app/Wardian/issues/575)) ([5b84326](https://github.com/wardian-app/Wardian/commit/5b84326121600a0fa7ec90d7cca17e08c129992c))


### Bug Fixes

* **chat:** keep chat cleared after terminal clear ([#549](https://github.com/wardian-app/Wardian/issues/549)) ([88a3da8](https://github.com/wardian-app/Wardian/commit/88a3da8b40a516e2d0fd60a3020453d47e43318e))
* **chat:** keep composer editable while processing ([#557](https://github.com/wardian-app/Wardian/issues/557)) ([d1cabe6](https://github.com/wardian-app/Wardian/commit/d1cabe62f94ebe4e4cbf9b132ab85623d6eea973))
* **e2e:** align Vite optimizer target ([#565](https://github.com/wardian-app/Wardian/issues/565)) ([9b6190f](https://github.com/wardian-app/Wardian/commit/9b6190f73e5c78040096ad48d9bc0bd58353855e))
* **explorer:** normalize watcher paths for refresh ([#547](https://github.com/wardian-app/Wardian/issues/547)) ([669773c](https://github.com/wardian-app/Wardian/commit/669773c783abac8c39a670f9f401a95f4c590df3))
* **grid:** restore terminal selection prop forwarding ([#593](https://github.com/wardian-app/Wardian/issues/593)) ([960d762](https://github.com/wardian-app/Wardian/commit/960d762f899483ebd05cd3d1a8d20a4dbc1c230b))
* **opencode:** launch Windows CLI through PATH ([#569](https://github.com/wardian-app/Wardian/issues/569)) ([30e34fd](https://github.com/wardian-app/Wardian/commit/30e34fd9a858ae3ea1cb15d43c6275d4b8ef6ca9))
* **performance:** reduce main view render lag ([#587](https://github.com/wardian-app/Wardian/issues/587)) ([2c016ae](https://github.com/wardian-app/Wardian/commit/2c016ae7a0390178a91bd23a3bc2da3c1a35307e))
* **remote:** hide mobile terminal composition echo ([#559](https://github.com/wardian-app/Wardian/issues/559)) ([252c70e](https://github.com/wardian-app/Wardian/commit/252c70e6d4df21d6fa0f0a82a7852036f09aee28))
* **remote:** prevent mobile terminal composer duplication ([#585](https://github.com/wardian-app/Wardian/issues/585)) ([7f7b29b](https://github.com/wardian-app/Wardian/commit/7f7b29b8b3ed2c67ae4555f00398ae0fd67de932))
* **security:** bump ws and vite overrides to clear all npm audit highs ([#563](https://github.com/wardian-app/Wardian/issues/563)) ([785f7a6](https://github.com/wardian-app/Wardian/commit/785f7a67d99020fe425907e8f633c44ee41d5504))
* **security:** resolve npm audit esbuild advisory ([#554](https://github.com/wardian-app/Wardian/issues/554)) ([20702fd](https://github.com/wardian-app/Wardian/commit/20702fd1696c05601d2b9070bd14676bee5f8514))
* **terminal:** brighten Antigravity dark text ([#555](https://github.com/wardian-app/Wardian/issues/555)) ([ddd57ae](https://github.com/wardian-app/Wardian/commit/ddd57ae4d8aa3d6e47ed1c4a8a5de256a0f63844))
* **terminal:** eliminate WebGL context churn and stale provider redraw quirks ([#544](https://github.com/wardian-app/Wardian/issues/544)) ([8c0086a](https://github.com/wardian-app/Wardian/commit/8c0086aaff51ba029212f7f217f8390bc6d32950))
* **terminal:** filter provider report injections ([#589](https://github.com/wardian-app/Wardian/issues/589)) ([3684517](https://github.com/wardian-app/Wardian/commit/36845176fb180c3597b4f3317f9d2804f33b4a2f))
* **terminal:** remove Antigravity response whitening ([#591](https://github.com/wardian-app/Wardian/issues/591)) ([3aeaab4](https://github.com/wardian-app/Wardian/commit/3aeaab413e24b177589fdf1d0d50f1b20aecfc9d))
* **terminal:** stop typed Codex color-probe garbage and theme its composer correctly ([#561](https://github.com/wardian-app/Wardian/issues/561)) ([7e91c29](https://github.com/wardian-app/Wardian/commit/7e91c2907662f674c4144798741a2d84c76f826c))


### Documentation

* **providers:** mark Gemini CLI as unmaintained, prefer Antigravity ([#572](https://github.com/wardian-app/Wardian/issues/572)) ([5050c0c](https://github.com/wardian-app/Wardian/commit/5050c0c2c48f8c1d627886ba82c31def52772dac))

## [0.4.1](https://github.com/wardian-app/Wardian/compare/v0.4.0...v0.4.1) (2026-06-12)


### Features

* **chat:** improve markdown rendering and activity feedback ([#527](https://github.com/wardian-app/Wardian/issues/527)) ([a8df8d9](https://github.com/wardian-app/Wardian/commit/a8df8d9c32de62c1671cf31409866b06f688cf64))
* **packaging:** add APT repository publishing workflow ([#536](https://github.com/wardian-app/Wardian/issues/536)) ([bb51737](https://github.com/wardian-app/Wardian/commit/bb517375786cab357ee357b5f5e04ea0f26265d5))
* **remote:** reconstruct mobile watchlist ([#499](https://github.com/wardian-app/Wardian/issues/499)) ([6dac31c](https://github.com/wardian-app/Wardian/commit/6dac31ced4ab0411e3f25a27f0971dd58bcc63c9))
* **theme:** rebuild dark mode as neutral high-contrast IDE palette ([#533](https://github.com/wardian-app/Wardian/issues/533)) ([6784342](https://github.com/wardian-app/Wardian/commit/678434281715d4fd07f172853ce5f1f6f9e5b648))


### Bug Fixes

* **cli:** honor watchlist spawn position setting ([#495](https://github.com/wardian-app/Wardian/issues/495)) ([1989450](https://github.com/wardian-app/Wardian/commit/1989450be35260192880bdceea39295a9fd94f91))
* **explorer:** refresh file tree from filesystem changes ([#491](https://github.com/wardian-app/Wardian/issues/491)) ([1e5b30a](https://github.com/wardian-app/Wardian/commit/1e5b30afd730f21782005f657cbd87086aa3ed5c))
* **remote:** remap mobile Codex composer fill ([#535](https://github.com/wardian-app/Wardian/issues/535)) ([66fe408](https://github.com/wardian-app/Wardian/commit/66fe40819872b4228a0015f670d8f137c91ecd0f))
* **runtime:** remove Claude stream flags from interactive launch ([#538](https://github.com/wardian-app/Wardian/issues/538)) ([17f89b2](https://github.com/wardian-app/Wardian/commit/17f89b285c61c4212c3995b92e90229048302c5f))
* **runtime:** silence Windows process wrappers ([#503](https://github.com/wardian-app/Wardian/issues/503)) ([3aa5145](https://github.com/wardian-app/Wardian/commit/3aa5145022622fcc796fb513cbb44499b2f6da96))
* **telemetry:** eliminate idle disk/CPU thrash and unblock startup restore ([#532](https://github.com/wardian-app/Wardian/issues/532)) ([4f85da4](https://github.com/wardian-app/Wardian/commit/4f85da494af243303358960543ca05cdb4dbad55))
* **terminal:** adapt Codex composer theme ([#530](https://github.com/wardian-app/Wardian/issues/530)) ([49f9156](https://github.com/wardian-app/Wardian/commit/49f91560ab8db72db8e09b48fb558c87496b5a34))
* **workflows:** restore browser E2E smoke coverage ([#486](https://github.com/wardian-app/Wardian/issues/486)) ([6d1506b](https://github.com/wardian-app/Wardian/commit/6d1506bbd8ed01883a69633fe06b9949acebd91a))
* **workflows:** route CLI exec through live control ([#506](https://github.com/wardian-app/Wardian/issues/506)) ([9df5ca2](https://github.com/wardian-app/Wardian/commit/9df5ca244d8dbf5b63b1571c3708ff383f237d98))


### Documentation

* align Wardian positioning and README demo ([#492](https://github.com/wardian-app/Wardian/issues/492)) ([e92034f](https://github.com/wardian-app/Wardian/commit/e92034f29f1f56b0a5319f51f7552952ae217311))
* **packaging:** publish APT install instructions ([#545](https://github.com/wardian-app/Wardian/issues/545)) ([0795951](https://github.com/wardian-app/Wardian/commit/07959510908a19886313a05957224a426dbf14f2))
* refine HabitatLayout navigation v2 spec ([#524](https://github.com/wardian-app/Wardian/issues/524)) ([184892b](https://github.com/wardian-app/Wardian/commit/184892b80a54e08dba860c5ab27196136d2fef3b))
* **research:** add shared agent memory references ([#497](https://github.com/wardian-app/Wardian/issues/497)) ([a2b045a](https://github.com/wardian-app/Wardian/commit/a2b045abdff03c889e6e30c3d4ca45a56261f4de))
* **specs:** normalize spec metadata ([#510](https://github.com/wardian-app/Wardian/issues/510)) ([cf1faa8](https://github.com/wardian-app/Wardian/commit/cf1faa80810c7f4893a383b864d3556c285d6582))

## [0.4.0](https://github.com/wardian-app/Wardian/compare/v0.3.8...v0.4.0) (2026-06-01)


### Features

* **cli:** Workflow Engine v2 thin CLI — exec/runs/replay (sub-project 4) ([#441](https://github.com/wardian-app/Wardian/issues/441)) ([a24dd45](https://github.com/wardian-app/Wardian/commit/a24dd45399c495a5993fa324a9a14c1a2c70619f))
* **explorer:** add configurable file click action ([#479](https://github.com/wardian-app/Wardian/issues/479)) ([7af8ef0](https://github.com/wardian-app/Wardian/commit/7af8ef0d8765be5c5a999e09bc202b8767c175be))
* **run-view:** Workflow Run View — observe mode (sub-project 3b) ([#438](https://github.com/wardian-app/Wardian/issues/438)) ([cde6a4e](https://github.com/wardian-app/Wardian/commit/cde6a4e88f11fad44192026c3027c102c581a282))
* **workflow-v2:** add invoker foundation ([#456](https://github.com/wardian-app/Wardian/issues/456)) ([5032e82](https://github.com/wardian-app/Wardian/commit/5032e8250e1de9b1b1d5fe9f8ea987b4756272b3))
* **workflow-v2:** live executor — drive real agents + run lifecycle (sub-project 5a) ([#448](https://github.com/wardian-app/Wardian/issues/448)) ([b5466df](https://github.com/wardian-app/Wardian/commit/b5466df5e311ec4fe48790d33adb495a637a093c))
* **workflow-v2:** monitoring sidebar + schedule UI (sub-project 6c) ([#458](https://github.com/wardian-app/Wardian/issues/458)) ([2bfddfb](https://github.com/wardian-app/Wardian/commit/2bfddfb87437a77bffc4806638218c1029282917))
* **workflow-v2:** schedule invoker (sub-project 6b) ([#457](https://github.com/wardian-app/Wardian/issues/457)) ([35e9e21](https://github.com/wardian-app/Wardian/commit/35e9e216ba14550cb6e2f3a2cd2644955506e1fa))
* **workflows:** stabilize authoring and monitoring ([#483](https://github.com/wardian-app/Wardian/issues/483)) ([06e3b7c](https://github.com/wardian-app/Wardian/commit/06e3b7cb02d623b20773f1acd001011680a0957f))
* **workflows:** unified Workflows view — edit/observe/run, collapse tabs (sub-project 5b) ([#450](https://github.com/wardian-app/Wardian/issues/450)) ([9d4a3fa](https://github.com/wardian-app/Wardian/commit/9d4a3fa952d45efc968d679b74bf272bf0ae28d3))


### Bug Fixes

* **agents:** stabilize action-needed status transitions ([#473](https://github.com/wardian-app/Wardian/issues/473)) ([ec6ff75](https://github.com/wardian-app/Wardian/commit/ec6ff756d857ec826f86f3e417fdafc8e63d0df2))
* **ci:** use release please PR output for lock sync ([#445](https://github.com/wardian-app/Wardian/issues/445)) ([09d513a](https://github.com/wardian-app/Wardian/commit/09d513ac9ee508b4934d2d7d8eab22a2382dec75))
* **cli:** speed up worktree discovery ([#455](https://github.com/wardian-app/Wardian/issues/455)) ([4a8fe80](https://github.com/wardian-app/Wardian/commit/4a8fe8023e9ed682c1266c69a423001dd4b6abb4))
* **release:** sync Cargo lockfile in release PRs ([#469](https://github.com/wardian-app/Wardian/issues/469)) ([594aeab](https://github.com/wardian-app/Wardian/commit/594aeabcc2ecf16514599d7228fdf8297eb8a83e))
* **remote:** restore workflow list compatibility ([#467](https://github.com/wardian-app/Wardian/issues/467)) ([dfc9f1d](https://github.com/wardian-app/Wardian/commit/dfc9f1df6e02c64c78356e22d3123d322828d28f))
* **remote:** tolerate missing workflow list ([#466](https://github.com/wardian-app/Wardian/issues/466)) ([3323789](https://github.com/wardian-app/Wardian/commit/33237892aa8fc1b322929989b099a887cb87d139))
* **runtime:** silence Windows background process launches ([#471](https://github.com/wardian-app/Wardian/issues/471)) ([6d8963d](https://github.com/wardian-app/Wardian/commit/6d8963d5cdee2334543e75de44060f8612fc9e08))
* **terminal:** lazy-load Codex scrollback ([#477](https://github.com/wardian-app/Wardian/issues/477)) ([ed1057f](https://github.com/wardian-app/Wardian/commit/ed1057f692d267ca58d68cc8b05113fa2ceec47b))
* **worktrees:** place agent worktrees beside source checkout ([#464](https://github.com/wardian-app/Wardian/issues/464)) ([1ecc44c](https://github.com/wardian-app/Wardian/commit/1ecc44c0c5a28ee976c06dd4d23d933229244e2e))


### Documentation

* add llms.txt index ([#449](https://github.com/wardian-app/Wardian/issues/449)) ([c262185](https://github.com/wardian-app/Wardian/commit/c262185cc32cfedbcad407c59b68e4f21e27ec21))

## [0.3.8](https://github.com/wardian-app/Wardian/compare/v0.3.7...v0.3.8) (2026-05-29)


### Features

* **builder:** Workflow Builder v2 — edit mode (sub-project 3a) ([#437](https://github.com/wardian-app/Wardian/issues/437)) ([2cbb0e7](https://github.com/wardian-app/Wardian/commit/2cbb0e7c0fcc7a37f6135d34d3018a9a0cc615f5))


### Bug Fixes

* **agent:** ignore stale status after clear ([#440](https://github.com/wardian-app/Wardian/issues/440)) ([0ab36b6](https://github.com/wardian-app/Wardian/commit/0ab36b626302492d7e7cffce1b8bf26891d86c11))
* **ci:** publish frontend Codecov coverage ([#433](https://github.com/wardian-app/Wardian/issues/433)) ([94e9be1](https://github.com/wardian-app/Wardian/commit/94e9be18aac7456d1098c40033e64a5159b4d5b6))
* **updater:** let Windows helper escape supervisor job ([#442](https://github.com/wardian-app/Wardian/issues/442)) ([259c7b3](https://github.com/wardian-app/Wardian/commit/259c7b3ed01c11685768de080c3490daa77c67f7))

## [0.3.7](https://github.com/wardian-app/Wardian/compare/v0.3.6...v0.3.7) (2026-05-29)


### Features

* **cli:** add provider-aware queued delivery ([#356](https://github.com/wardian-app/Wardian/issues/356)) ([f4bf0a6](https://github.com/wardian-app/Wardian/commit/f4bf0a677542d36ac1a1c0b8593cd334877cdf5e))
* **engine:** v2 durable engine + consolidate workflow/engine into wardian-core ([#429](https://github.com/wardian-app/Wardian/issues/429)) ([8be5d7f](https://github.com/wardian-app/Wardian/commit/8be5d7f354cd8028785a4401104da78fe644ed7a))
* **explorer:** open files in external editor ([#419](https://github.com/wardian-app/Wardian/issues/419)) ([6940bee](https://github.com/wardian-app/Wardian/commit/6940beea3e7eb2a9c062ac628bab4afa71174889))
* **graph:** add agent relationship graph view ([#348](https://github.com/wardian-app/Wardian/issues/348)) ([4ecc0ba](https://github.com/wardian-app/Wardian/commit/4ecc0bac242d765f864874253f8ba1764d1fc689))
* **grid:** add chat mode for agent cards ([#345](https://github.com/wardian-app/Wardian/issues/345)) ([34ab3f6](https://github.com/wardian-app/Wardian/commit/34ab3f6875f865fa7864ab1bc7284e592a5d87cc))
* **grid:** add chat-first card composition mode ([#410](https://github.com/wardian-app/Wardian/issues/410)) ([a8a21d9](https://github.com/wardian-app/Wardian/commit/a8a21d9db3ca7bca35b73127f1d613393d0b56f3))
* **providers:** add antigravity support ([#327](https://github.com/wardian-app/Wardian/issues/327)) ([38fc7a7](https://github.com/wardian-app/Wardian/commit/38fc7a73b421b80ffa34152e0d62a88f4ba89893))
* **queue:** add action-needed alerts and filters ([#383](https://github.com/wardian-app/Wardian/issues/383)) ([bb3e43e](https://github.com/wardian-app/Wardian/commit/bb3e43ea1b2661f17b648ef64e898b3157f85154))
* **release:** add OS package manager manifests ([#326](https://github.com/wardian-app/Wardian/issues/326)) ([376b469](https://github.com/wardian-app/Wardian/commit/376b469d5bff048dd4615e63675fda2fcd8b62ed))
* **remote:** add interactive terminal attach ([#398](https://github.com/wardian-app/Wardian/issues/398)) ([50050a3](https://github.com/wardian-app/Wardian/commit/50050a3dffd30295f8ead4115dc211cb5552c64f))
* **remote:** add local-control PWA v1 ([#343](https://github.com/wardian-app/Wardian/issues/343)) ([1bcb50a](https://github.com/wardian-app/Wardian/commit/1bcb50ac55d0be421e7bf6a1790e0f04385d9938))
* **remote:** default mobile agent detail to terminal ([#370](https://github.com/wardian-app/Wardian/issues/370)) ([35a358a](https://github.com/wardian-app/Wardian/commit/35a358ad73d71b25220be53e492a56ff25f77df3))
* **remote:** warn when setup is incomplete ([#402](https://github.com/wardian-app/Wardian/issues/402)) ([8b31057](https://github.com/wardian-app/Wardian/commit/8b3105798244503d8ab1a4aacbf17d7bdc05a751))
* **settings:** add global settings modal and sparse defaults ([#341](https://github.com/wardian-app/Wardian/issues/341)) ([aec4904](https://github.com/wardian-app/Wardian/commit/aec4904fb57585b94bf30a6bc9d2309f7558aea9))
* **settings:** add titlebar telemetry visibility ([#382](https://github.com/wardian-app/Wardian/issues/382)) ([8ba4f21](https://github.com/wardian-app/Wardian/commit/8ba4f2173e8dfae3cf18061689c92172b4c0a30c))
* **settings:** configure watchlist spawn position ([#366](https://github.com/wardian-app/Wardian/issues/366)) ([79696a1](https://github.com/wardian-app/Wardian/commit/79696a15efdc97e3eea49e85d1c221ab82d0f790))
* **terminal:** add conservative mac select-all shortcut ([#404](https://github.com/wardian-app/Wardian/issues/404)) ([e2689f5](https://github.com/wardian-app/Wardian/commit/e2689f59e27f6ee8e030091a75375fbac6297ae0))
* **watchlist:** collapse team members ([#359](https://github.com/wardian-app/Wardian/issues/359)) ([78420fa](https://github.com/wardian-app/Wardian/commit/78420fa89fb62bec941c142c3cd3f78c825a82ac))
* **workflow:** wardian-workflow library + node type registry (v2 sub-project 1) ([#426](https://github.com/wardian-app/Wardian/issues/426)) ([63fd078](https://github.com/wardian-app/Wardian/commit/63fd078fa753f74d398eb47d2a9dc7fe3eaec84b))


### Bug Fixes

* **ci:** isolate provider hydration test state ([#412](https://github.com/wardian-app/Wardian/issues/412)) ([e91a676](https://github.com/wardian-app/Wardian/commit/e91a6761dddfee588bdf6394c21ecfc9dc446989))
* **engine:** submit Codex prompts after echo ([#431](https://github.com/wardian-app/Wardian/issues/431)) ([458794b](https://github.com/wardian-app/Wardian/commit/458794b7938b55541f6eadac4a43b9ee0d744a51))
* **git:** repair sidebar commit and publish flows ([#416](https://github.com/wardian-app/Wardian/issues/416)) ([1fb1792](https://github.com/wardian-app/Wardian/commit/1fb1792fbbb5a3828fe27caf91a8a5c829b925d2))
* **mailbox:** validate real-provider delivery ([#414](https://github.com/wardian-app/Wardian/issues/414)) ([5ed5ab2](https://github.com/wardian-app/Wardian/commit/5ed5ab2bbeaa736525bb423da9a668b1238dd6d8))
* **providers:** prevent antigravity watcher from auto-resuming on clear ([#367](https://github.com/wardian-app/Wardian/issues/367)) ([779e438](https://github.com/wardian-app/Wardian/commit/779e4381ef21739cfe195dcf45ff6bac68f6b065))
* **queue:** use native action-needed alerts ([#422](https://github.com/wardian-app/Wardian/issues/422)) ([cec6b37](https://github.com/wardian-app/Wardian/commit/cec6b37a906922ed15a83317eff61f32d1ee60b2))
* **runtime:** claim control endpoint outside Tokio context ([#374](https://github.com/wardian-app/Wardian/issues/374)) ([41dcdec](https://github.com/wardian-app/Wardian/commit/41dcdececf56e69f5987d842038e2e759cfa69c0))
* **runtime:** harden reliability audit failure modes ([#352](https://github.com/wardian-app/Wardian/issues/352)) ([f6a9387](https://github.com/wardian-app/Wardian/commit/f6a93878caa1425ffc994b630e77b46acf535882))
* **runtime:** isolate debug app home ([#372](https://github.com/wardian-app/Wardian/issues/372)) ([675775a](https://github.com/wardian-app/Wardian/commit/675775a5748820f8ff549f76a0341c3e72d60758))
* **runtime:** serialize agent lifecycle operations ([#338](https://github.com/wardian-app/Wardian/issues/338)) ([d450c40](https://github.com/wardian-app/Wardian/commit/d450c404d06a5bba88718d22e099fd97edf3ce90))
* **terminal:** stabilize provider redraw scrollback ([#428](https://github.com/wardian-app/Wardian/issues/428)) ([8338801](https://github.com/wardian-app/Wardian/commit/8338801905f8c495f0702363335fcb2277987a4d))
* **terminal:** stabilize resize rendering ([#389](https://github.com/wardian-app/Wardian/issues/389)) ([ddefcc6](https://github.com/wardian-app/Wardian/commit/ddefcc65efdc36be89b3a138eb5fb208e771aa47))
* **terminal:** WebGL leak, clear-time PTY race, codex dedup, cursor style ([#357](https://github.com/wardian-app/Wardian/issues/357)) ([d3023ed](https://github.com/wardian-app/Wardian/commit/d3023ed7dbe762579520665561296e25c02bf5f8))
* **ui:** capitalize roster provider labels ([#340](https://github.com/wardian-app/Wardian/issues/340)) ([efd2b4a](https://github.com/wardian-app/Wardian/commit/efd2b4a244a238a0b104b021d245b16f797af164))
* **ui:** compact sidebar titles ([#380](https://github.com/wardian-app/Wardian/issues/380)) ([461a1e9](https://github.com/wardian-app/Wardian/commit/461a1e94e834ec77074115f6e4cd32e296d54fae))
* **ui:** fit small-screen double grid ([#385](https://github.com/wardian-app/Wardian/issues/385)) ([2435190](https://github.com/wardian-app/Wardian/commit/2435190f63cacebb96c2796e7545c7554e868a65))
* **worktrees:** sync Wardian worktrees with Git registry ([#417](https://github.com/wardian-app/Wardian/issues/417)) ([f2cca29](https://github.com/wardian-app/Wardian/commit/f2cca298bce487688a818f73653fa79305c079ab))


### Documentation

* **remote:** expand Tailscale setup guide ([#388](https://github.com/wardian-app/Wardian/issues/388)) ([d747289](https://github.com/wardian-app/Wardian/commit/d747289890d58e438767253b16235ac51a802293))

## [0.3.6](https://github.com/tangemicioglu/Wardian/compare/v0.3.5...v0.3.6) (2026-05-19)


### Features

* **agents:** add copy full agent command ([#262](https://github.com/tangemicioglu/Wardian/issues/262)) ([4776ece](https://github.com/tangemicioglu/Wardian/commit/4776ece9502a95ccea90f4f2f69204c6b13eaf6e))
* **cli:** add command send mode ([#253](https://github.com/tangemicioglu/Wardian/issues/253)) ([1d7b66f](https://github.com/tangemicioglu/Wardian/commit/1d7b66fb3922eb9998fe32e122f492b869dcd7f1))
* **cli:** add structured ask replies ([#257](https://github.com/tangemicioglu/Wardian/issues/257)) ([63841ef](https://github.com/tangemicioglu/Wardian/commit/63841efad998cba8f26083afcc80691f4a0a5e35))
* **onboarding:** add contextual help entry points ([#294](https://github.com/tangemicioglu/Wardian/issues/294)) ([1df9c36](https://github.com/tangemicioglu/Wardian/commit/1df9c36e5dcb36fa54ef747d82a5bbe1e1d95ef4))
* **providers:** gate unavailable provider runtimes ([#311](https://github.com/tangemicioglu/Wardian/issues/311)) ([123553f](https://github.com/tangemicioglu/Wardian/commit/123553fea1b5adbe0d171e73e39bec47b683ebc6))
* **settings:** add guarded in-app updater ([#313](https://github.com/tangemicioglu/Wardian/issues/313)) ([fa8ea91](https://github.com/tangemicioglu/Wardian/commit/fa8ea9156099b77f1fd75ffa4364f064648858e7))


### Bug Fixes

* **agents:** hide provider resume ids ([#289](https://github.com/tangemicioglu/Wardian/issues/289)) ([8a9ac6e](https://github.com/tangemicioglu/Wardian/commit/8a9ac6e2c8fc9ca5cd86a7d76e9b95cd0820850b))
* **cli:** detect current Codex ready prompt ([#305](https://github.com/tangemicioglu/Wardian/issues/305)) ([414c8b9](https://github.com/tangemicioglu/Wardian/commit/414c8b9d9854b785e5a097a792aa4ae9d60a853e))
* **deps:** resolve dependabot vulnerabilities ([#316](https://github.com/tangemicioglu/Wardian/issues/316)) ([eed52d7](https://github.com/tangemicioglu/Wardian/commit/eed52d75072086c5bc471135a24155c22429f296))
* **gemini:** align manual session lifecycle ([#267](https://github.com/tangemicioglu/Wardian/issues/267)) ([45a6f97](https://github.com/tangemicioglu/Wardian/commit/45a6f972ef1b46be34ac2c4caee8d91af76ab64e))
* **gemini:** handle empty restarts and patch paths ([#309](https://github.com/tangemicioglu/Wardian/issues/309)) ([bcee066](https://github.com/tangemicioglu/Wardian/commit/bcee0668cfd1f99cc0d3a523f13fbe211b818f72))
* **gemini:** resume restored manual sessions ([#301](https://github.com/tangemicioglu/Wardian/issues/301)) ([cfc1a28](https://github.com/tangemicioglu/Wardian/commit/cfc1a28c0d14691a271562d8f94714c61a1104e9))
* **release:** sync Rust workspace versions ([#261](https://github.com/tangemicioglu/Wardian/issues/261)) ([241f06e](https://github.com/tangemicioglu/Wardian/commit/241f06eb53f93b6f200328aef16c8f4b6b559b08))
* **runtime:** harden agent update telemetry ([#303](https://github.com/tangemicioglu/Wardian/issues/303)) ([4770f3f](https://github.com/tangemicioglu/Wardian/commit/4770f3f44e105aed9f26b929426c2dd8d60dcb34))
* **source-control:** show active worktree name ([#265](https://github.com/tangemicioglu/Wardian/issues/265)) ([0cd5e18](https://github.com/tangemicioglu/Wardian/commit/0cd5e18433857ab92136344f7f30a6aa8c88bd64))
* **terminal:** harden real-provider PTY rendering ([#271](https://github.com/tangemicioglu/Wardian/issues/271)) ([20e5926](https://github.com/tangemicioglu/Wardian/commit/20e5926634d9aa46ba922d41bda08b2a2091aefe))
* **ui:** simplify help links and grid resizing ([#318](https://github.com/tangemicioglu/Wardian/issues/318)) ([59c83bd](https://github.com/tangemicioglu/Wardian/commit/59c83bd8eabac31e9ce0cceccd0032b198cb59ab))
* **ui:** tighten three-column shell density ([#285](https://github.com/tangemicioglu/Wardian/issues/285)) ([d8bb927](https://github.com/tangemicioglu/Wardian/commit/d8bb9278df0f7c05f6d5acfff27c6f33886ff11b))


### Documentation

* add first-run onboarding guide ([#293](https://github.com/tangemicioglu/Wardian/issues/293)) ([7a0c8c7](https://github.com/tangemicioglu/Wardian/commit/7a0c8c7da56edff7482137dfdb4b601f702c5728))
* add first-run troubleshooting guide ([#297](https://github.com/tangemicioglu/Wardian/issues/297)) ([64c68da](https://github.com/tangemicioglu/Wardian/commit/64c68da00d108730af678d65d10f3256756f27d3))
* add provider readiness guide ([#296](https://github.com/tangemicioglu/Wardian/issues/296)) ([48495ac](https://github.com/tangemicioglu/Wardian/commit/48495ac065b958769c197e2e2a4330ab196a0dc9))
* define docs maintenance workflow ([#299](https://github.com/tangemicioglu/Wardian/issues/299)) ([aa21521](https://github.com/tangemicioglu/Wardian/commit/aa21521c970afbed2da1494c89f78ed6f742a1c7))
* organize task-oriented feature guides ([#295](https://github.com/tangemicioglu/Wardian/issues/295)) ([3878fe1](https://github.com/tangemicioglu/Wardian/commit/3878fe1817331aa6db0a585d8d21b5592edbbc32))
* **providers:** standardize supported provider docs ([#291](https://github.com/tangemicioglu/Wardian/issues/291)) ([9d7688a](https://github.com/tangemicioglu/Wardian/commit/9d7688a9e833c622e4b75c8544b5de6c8274a5f8))
* publish VitePress documentation site ([#286](https://github.com/tangemicioglu/Wardian/issues/286)) ([885ddd0](https://github.com/tangemicioglu/Wardian/commit/885ddd0e154378c677808077bbfe46f38964b515))
* **readme:** refresh demo walkthrough gif ([#251](https://github.com/tangemicioglu/Wardian/issues/251)) ([84e4cd5](https://github.com/tangemicioglu/Wardian/commit/84e4cd578983870901a184e83780300ac3208155))
* refresh provider runtime references ([#307](https://github.com/tangemicioglu/Wardian/issues/307)) ([b365e51](https://github.com/tangemicioglu/Wardian/commit/b365e516010fac1de1f3c073644520a6df7b341b))
* **research:** add org control plane references ([#259](https://github.com/tangemicioglu/Wardian/issues/259)) ([28f35cc](https://github.com/tangemicioglu/Wardian/commit/28f35cc6bed642070af2606d7c62a9bceb07fb52))

## [0.3.5](https://github.com/tangemicioglu/Wardian/compare/v0.3.4...v0.3.5) (2026-05-12)


### Features

* **agent:** add custom clone flow ([#220](https://github.com/tangemicioglu/Wardian/issues/220)) ([3589c2d](https://github.com/tangemicioglu/Wardian/commit/3589c2d760d916811b6928f3c5117f915f659d05))
* **cli:** add ask command for one-turn agent queries ([#215](https://github.com/tangemicioglu/Wardian/issues/215)) ([55cd1e8](https://github.com/tangemicioglu/Wardian/commit/55cd1e8a576c7cdcbe35bf88447a1d591b9ceccc))
* **cli:** add worktree and watchlist parity slice ([#242](https://github.com/tangemicioglu/Wardian/issues/242)) ([daa6e18](https://github.com/tangemicioglu/Wardian/commit/daa6e18eb5decf60b12a21a500b6dca6479578e2))
* **worktrees:** support shared agent worktrees ([#223](https://github.com/tangemicioglu/Wardian/issues/223)) ([263f5b9](https://github.com/tangemicioglu/Wardian/commit/263f5b991132444c35f7bbd506445c9b0645f2a0))


### Bug Fixes

* **agent-status:** gate live status transitions ([#236](https://github.com/tangemicioglu/Wardian/issues/236)) ([6aad196](https://github.com/tangemicioglu/Wardian/commit/6aad1965d9c992b48b517030b9ee0ae6f6e5baed))
* **agents:** keep cloned agents in source team ([#225](https://github.com/tangemicioglu/Wardian/issues/225)) ([9b19b77](https://github.com/tangemicioglu/Wardian/commit/9b19b77d443ebf158713a1a97c9aec4d625191e5))
* **codex:** share Windows sandbox support ([#238](https://github.com/tangemicioglu/Wardian/issues/238)) ([5bd6e80](https://github.com/tangemicioglu/Wardian/commit/5bd6e80a006d61bece9711990d980c30d7491dc3))
* **control:** stabilize provider agent communication ([#222](https://github.com/tangemicioglu/Wardian/issues/222)) ([032faf4](https://github.com/tangemicioglu/Wardian/commit/032faf4a9c2202be661a79780457d6fb3030fd3b))
* **queue:** prevent overflow cards from shrinking ([#227](https://github.com/tangemicioglu/Wardian/issues/227)) ([9946f11](https://github.com/tangemicioglu/Wardian/commit/9946f11ea519b823281b2496b10cf647f74dd728))
* **release:** publish unified installers ([#206](https://github.com/tangemicioglu/Wardian/issues/206)) ([2c297ef](https://github.com/tangemicioglu/Wardian/commit/2c297efda9848447e9dbf04d270b2eba4d7b3f35))
* **watchlist:** preserve Claude last queried on launch ([#247](https://github.com/tangemicioglu/Wardian/issues/247)) ([f327e22](https://github.com/tangemicioglu/Wardian/commit/f327e22be017a566539ae47ef8172297b834461b))
* **workflows:** detect live agent turn completion ([#230](https://github.com/tangemicioglu/Wardian/issues/230)) ([4231116](https://github.com/tangemicioglu/Wardian/commit/423111633cd26607fe6288c8eaa77e4fed8a2cbc))


### Documentation

* add core feature screenshots ([#233](https://github.com/tangemicioglu/Wardian/issues/233)) ([a5450f2](https://github.com/tangemicioglu/Wardian/commit/a5450f21bc1c9411cd0cd9786b56fd23f1d05795))
* highlight CLI, Queue, and workflows ([#249](https://github.com/tangemicioglu/Wardian/issues/249)) ([bd6f98e](https://github.com/tangemicioglu/Wardian/commit/bd6f98e9492b945e375073c44acde4a7613c0d51))
* **research:** add roadmap reference maps ([#240](https://github.com/tangemicioglu/Wardian/issues/240)) ([042326c](https://github.com/tangemicioglu/Wardian/commit/042326c38388c21cc4fd46dac052f1e0e5eacfa0))
* specify custom agent clone ([86d9f60](https://github.com/tangemicioglu/Wardian/commit/86d9f60e3d8865b0f1790b4ae065a092281084b8))

## [0.3.4](https://github.com/tangemicioglu/Wardian/compare/v0.3.3...v0.3.4) (2026-05-04)


### Features

* **agents:** order new sessions predictably ([#204](https://github.com/tangemicioglu/Wardian/issues/204)) ([3c91f24](https://github.com/tangemicioglu/Wardian/commit/3c91f24bb1757476fb28eac0a7aec44379a52896))
* **cli:** implement Wardian agent command ([#193](https://github.com/tangemicioglu/Wardian/issues/193)) ([c2f1303](https://github.com/tangemicioglu/Wardian/commit/c2f1303cc022bd498f97eeea676c47bd95e5972a))
* **library:** refresh skills while Wardian is online ([#190](https://github.com/tangemicioglu/Wardian/issues/190)) ([319eb25](https://github.com/tangemicioglu/Wardian/commit/319eb25b20f6cb99bff79559132a34addf40cdbc))
* **settings:** add terminal font controls ([ffbc953](https://github.com/tangemicioglu/Wardian/commit/ffbc95387e3f6eae5f0c2ce19ed75d212bd2942b))
* **settings:** add terminal font controls ([8ae8ef2](https://github.com/tangemicioglu/Wardian/commit/8ae8ef24dab646f37c54ca25b77e8c7a3f3c524b))
* **sidebar:** add terminal navigation item ([#195](https://github.com/tangemicioglu/Wardian/issues/195)) ([8f02066](https://github.com/tangemicioglu/Wardian/commit/8f0206670ee6eb0e1f8573bba2bd59c31e933bd4))
* **spawn:** generate names for blank agents ([#197](https://github.com/tangemicioglu/Wardian/issues/197)) ([7bd89d7](https://github.com/tangemicioglu/Wardian/commit/7bd89d7feb977ffee861f5b230857fe6657e45c8))
* **terminal:** add standalone user terminal panel ([#198](https://github.com/tangemicioglu/Wardian/issues/198)) ([1079b31](https://github.com/tangemicioglu/Wardian/commit/1079b31ed66c5639eef331bbe8b2bd18fd6ee1dc))


### Bug Fixes

* **runtime:** repair macos build after spawn enablement ([a0cd827](https://github.com/tangemicioglu/Wardian/commit/a0cd827b9db16fcc27fb93909eec1e3bea9b0d35))
* **runtime:** repair macOS build after spawn enablement ([2aec49d](https://github.com/tangemicioglu/Wardian/commit/2aec49d32313c9cded445b447e7ebb778b5b3745))
* **terminal:** refine scroll behavior for TUI agents ([#188](https://github.com/tangemicioglu/Wardian/issues/188)) ([1b70b86](https://github.com/tangemicioglu/Wardian/commit/1b70b863b5cd6c48c0e368e71fef1edd8b5d258d))
* **terminal:** select agent on terminal focus ([#189](https://github.com/tangemicioglu/Wardian/issues/189)) ([aba5ce3](https://github.com/tangemicioglu/Wardian/commit/aba5ce3f5d24414934f0705530dcec724ba7db96))


### Documentation

* add README status badges ([4d80542](https://github.com/tangemicioglu/Wardian/commit/4d8054261878a554420ddfd7d779c11e3ce6b5b0))
* add README status badges ([f664700](https://github.com/tangemicioglu/Wardian/commit/f664700bbc6746c1263cfb8de8d58eb09c19a776))

## [0.3.3](https://github.com/tangemicioglu/Wardian/compare/v0.3.2...v0.3.3) (2026-05-01)


### Bug Fixes

* **agent:** enable spawn on non-windows ([ce0ed2a](https://github.com/tangemicioglu/Wardian/commit/ce0ed2a18d65d667fa57a5395004f11cdbc7d898))
* **agent:** enable spawn on non-Windows ([f716168](https://github.com/tangemicioglu/Wardian/commit/f71616822fdab3cf181abf9d309669b33d159386))
* **release:** resolve draft releases for backfill ([135554a](https://github.com/tangemicioglu/Wardian/commit/135554a00ac7e3338f3ee031d98e8c5aaaf33048))
* **release:** resolve draft releases for manual backfill ([edf21a9](https://github.com/tangemicioglu/Wardian/commit/edf21a9e82a96a430cc3b4f51c5695f91d85635a))
* **runtime:** close non-windows compatibility gaps ([ced70af](https://github.com/tangemicioglu/Wardian/commit/ced70afa235e9d28f381ea89b05f815aa004fc91))
* **runtime:** close non-Windows compatibility gaps ([0c4a3c4](https://github.com/tangemicioglu/Wardian/commit/0c4a3c465a1152095b81c5ea6f5a81485ea9eddd))

## [0.3.2](https://github.com/tangemicioglu/Wardian/compare/v0.3.1...v0.3.2) (2026-04-30)


### Features

* **agent:** add backend clone command ([47b3a99](https://github.com/tangemicioglu/Wardian/commit/47b3a99d59a45398ea1eb955c83422b190df3895))
* **agent:** add single-agent clone actions ([ada7fe9](https://github.com/tangemicioglu/Wardian/commit/ada7fe95e9be780ee3d436736ced7ad439b9949d))
* **agent:** expose clone in context menu ([f47df1e](https://github.com/tangemicioglu/Wardian/commit/f47df1ebb7a4098bc9f0e16513b03cc6b6a48089))
* **agents:** add workspace folder picker ([ee23a44](https://github.com/tangemicioglu/Wardian/commit/ee23a4491195cc5961e5a6936be558a51f6a5867))
* **agents:** add workspace folder picker ([37f4415](https://github.com/tangemicioglu/Wardian/commit/37f4415a52db2f8942e51d4d46d272da65dbbdcd))


### Bug Fixes

* **agent:** harden profile clone behavior ([848b539](https://github.com/tangemicioglu/Wardian/commit/848b539de75390b54343ea7b80b3f7f2ff9bf2d5))
* **git:** restore source control status ([8f1caa2](https://github.com/tangemicioglu/Wardian/commit/8f1caa268875daa66f4c7effe04f1ebca14b117d))
* **git:** restore source control status ([94df3cc](https://github.com/tangemicioglu/Wardian/commit/94df3cca35a91a9c7085a21ca4d546f36661e42d))
* **library:** list linked deployed skills ([fb526fc](https://github.com/tangemicioglu/Wardian/commit/fb526fcdbc14fddb8565247ad21e6a8f4b6f193a))
* **library:** list linked deployed skills ([94fb233](https://github.com/tangemicioglu/Wardian/commit/94fb233db1335a407f4fe7fa7f179dca9f6b4e3b))
* **release:** backfill tauri assets from release drafts ([5110d0f](https://github.com/tangemicioglu/Wardian/commit/5110d0fcd1975c06c6a446a6dd7017ccc37240f7))
* **release:** force tags for draft releases ([ad32cf2](https://github.com/tangemicioglu/Wardian/commit/ad32cf22c3fa7433e31a2abe05e36f5ceaec6697))
* **release:** force tags for draft releases ([736147d](https://github.com/tangemicioglu/Wardian/commit/736147d85f0cc1cd4eacca0f999385ebf5923fdb))
* **release:** upload assets from release drafts ([b5368fe](https://github.com/tangemicioglu/Wardian/commit/b5368fe9417d6262d7ac1e2f3aed9a40be40be45))
* **runtime:** import macos path helper for headless builds ([69c401a](https://github.com/tangemicioglu/Wardian/commit/69c401a254df6e0c304941355f09c3433a06be5d))
* **watchlist:** preserve last queried on relaunch ([b9a6145](https://github.com/tangemicioglu/Wardian/commit/b9a6145092de2b8aaf76799a967a5ac9b609f713))
* **watchlist:** preserve last queried on relaunch ([3512a4f](https://github.com/tangemicioglu/Wardian/commit/3512a4f4decabba96e619be8dc659859a82c50ba))
* **workflows:** open run modal in main view ([6a32ae1](https://github.com/tangemicioglu/Wardian/commit/6a32ae17482dd6917aa4a38a527a251f9477c89f))


### Documentation

* **agent:** plan clone implementation ([c626d1d](https://github.com/tangemicioglu/Wardian/commit/c626d1dd4d45d5bb5df6f1811c98de8577dad80e))
* **agent:** specify clone menu behavior ([3d4376e](https://github.com/tangemicioglu/Wardian/commit/3d4376e9c0479861fbeabbbc195d1c0886a3a467))

## [0.3.1](https://github.com/tangemicioglu/Wardian/compare/v0.3.0...v0.3.1) (2026-04-27)


### Features

* **agents:** implement unique identity and SQLite status tracking ([0ffc996](https://github.com/tangemicioglu/Wardian/commit/0ffc996d7ba1474bd58cd2231ebd941a6c42f2fd))
* **agents:** robust identity rotation and non-destructive clear ([f962f69](https://github.com/tangemicioglu/Wardian/commit/f962f6937f369511934b84f218ff85c29637c078))
* **grid:** honor gridStacked mode with exit button ([9e7d37f](https://github.com/tangemicioglu/Wardian/commit/9e7d37f114d810541717852e10777725b96e6f3c))
* **grid:** live multi-column preview during stack-exit drag ([09c4a9c](https://github.com/tangemicioglu/Wardian/commit/09c4a9c2b0a58aae6bf8edf0e31a89e8bd67a07e))
* **grid:** trigger stacked mode when drag snaps to full width ([eba167f](https://github.com/tangemicioglu/Wardian/commit/eba167f5e2c4c17b170870d06a4fdef549ce7a03))
* **layout:** add SidebarResizeHandle component ([6ad2433](https://github.com/tangemicioglu/Wardian/commit/6ad24336da98968ed7d76130ee23d7d16258ebbd))
* **layout:** extend useLayoutStore with sidebar widths and gridStacked ([bf008a3](https://github.com/tangemicioglu/Wardian/commit/bf008a35ffb51693c8d7e113e33a04d76c300574))
* **layout:** make left sidebar resizable ([976bd24](https://github.com/tangemicioglu/Wardian/commit/976bd2463282a4866c91830d59d10389e47e233e))
* **layout:** make right sidebar (AgentWatchlist) resizable ([d49bdd0](https://github.com/tangemicioglu/Wardian/commit/d49bdd04eddf46f7e9264334250e83f846bad589))
* **layout:** wire useLayoutStore sidebar widths to CSS variables ([2764e7c](https://github.com/tangemicioglu/Wardian/commit/2764e7cde147650614be90d7eb335e50a3ad7b46))
* **testing:** implement Spec 025 — coverage reporting and screenshot docs ([3cd331b](https://github.com/tangemicioglu/Wardian/commit/3cd331ba350911d3e0ec6048d8397a08f4308124))
* **watchlist:** flatten sorted team members ([10cd057](https://github.com/tangemicioglu/Wardian/commit/10cd057fae361770073941e5c47e38edb6a1b41a))


### Bug Fixes

* address PR review feedback ([4e61ea6](https://github.com/tangemicioglu/Wardian/commit/4e61ea6dd44be9fe59c3c7d5e9f3e7d1ed9e8d5d))
* **agents:** Build freeze ([841cb69](https://github.com/tangemicioglu/Wardian/commit/841cb6938d1e37e0ee6136fc3a6fd2f86c9d189c))
* **build:** switch Vite minifier to terser to unbreak xterm.js in release ([4b10d0b](https://github.com/tangemicioglu/Wardian/commit/4b10d0b6df42a9b066e175f4f6c2bd1fd7693a61))
* **ci/security/docs:** CI coverage install, security patches, Linux stable ([70cc008](https://github.com/tangemicioglu/Wardian/commit/70cc00814b4715d00a92b60c0cec99322e96fc9f))
* **ci:** unblock coverage install and linux check ([2b1fb24](https://github.com/tangemicioglu/Wardian/commit/2b1fb2406b3a45a5ee045c77014095fc948262bb))
* **ci:** unblock coverage install and linux check ([2d99094](https://github.com/tangemicioglu/Wardian/commit/2d990941efe1aa537344cd56a9b6aa05da248b33))
* **claude:** prevent stuck 'Processing' status by recognizing result events ([4b8be7c](https://github.com/tangemicioglu/Wardian/commit/4b8be7cdf79b59b35869019bbd6215dd2213a78e))
* **codex:** resolve provider session identity mismatch and state recovery ([d45b36d](https://github.com/tangemicioglu/Wardian/commit/d45b36dab96613d8650a2c8cfbf932a94cca859c))
* dedupe app and agent telemetry ([116eaef](https://github.com/tangemicioglu/Wardian/commit/116eaefe6d0edb6a93887d6dcad89f98d26645f0))
* **deps:** explicitly add @testing-library/dom peer dep to unblock unit tests ([9b16a22](https://github.com/tangemicioglu/Wardian/commit/9b16a221f56fa1159771b05e594ac8047dbd37b4))
* **dev:** prevent stale Vite module caching ([fc93e47](https://github.com/tangemicioglu/Wardian/commit/fc93e4711e1230a8214dff861d3a985c1bfb221f))
* **e2e:** remove generic screenshot workflow ([0fa7004](https://github.com/tangemicioglu/Wardian/commit/0fa70044ccbc034c673f61c7e883b252172d4f39))
* **e2e:** resolve screenshots path in ESM ([e224ab6](https://github.com/tangemicioglu/Wardian/commit/e224ab6946df75890180e9dc7e8e84e41b1d7e0e))
* **fs:** minor explorer open hotfix ([90c1487](https://github.com/tangemicioglu/Wardian/commit/90c1487a95a4b869d17bf60952be99f2a9b49cc6))
* **gemini/codex:** session identity, state recovery, and status tracking ([bd6bbbd](https://github.com/tangemicioglu/Wardian/commit/bd6bbbd7691d8c1da68b6d1fc7a92ae9ae9e0af4))
* **gemini:** bootstrap fresh session on clear and fix Processing status ([ff93df8](https://github.com/tangemicioglu/Wardian/commit/ff93df8d79f26ec3934ff0fc32f7d29da999b090))
* **gemini:** resolve session clear and action needed state synchronization ([24a4bae](https://github.com/tangemicioglu/Wardian/commit/24a4bae52dd40f52f50e1a8544cc22cf8d2fe58c))
* **gemini:** resolve session ID mismatch and state recovery ([89b79d5](https://github.com/tangemicioglu/Wardian/commit/89b79d568fbd7428b5c863459670d12d67074c1e))
* **gemini:** resolve session identity tracking and action needed detection ([00f75a6](https://github.com/tangemicioglu/Wardian/commit/00f75a68a0930313d45586b65620255cdaaba9f5))
* **grid:** correct maximized layout, add background menu, and fix scroll whitespace ([d053424](https://github.com/tangemicioglu/Wardian/commit/d053424aae59404e3f96c9bdfbce2a6d83b596b8))
* **grid:** switch maximized agent from watchlist ([5c75bf2](https://github.com/tangemicioglu/Wardian/commit/5c75bf2c05fe5e8ec48b145ffd143eb0c003ec56))
* **layout:** address PR [#130](https://github.com/tangemicioglu/Wardian/issues/130) review comments ([39c9f08](https://github.com/tangemicioglu/Wardian/commit/39c9f08cc03a10927b84aa0c0b4b59f0a3e5494f))
* **layout:** resizable sidebars and forced stacked grid mode ([d5c1354](https://github.com/tangemicioglu/Wardian/commit/d5c1354518012abdf94cb6a138e3b1b7724dfcb0))
* **library:** link deployed skills to source ([a91f8ae](https://github.com/tangemicioglu/Wardian/commit/a91f8ae8799c0ac28649da5e817817c81411262f))
* **library:** link deployed skills to source ([7284f18](https://github.com/tangemicioglu/Wardian/commit/7284f18be3407b4b2b9f3a0b45d0b8358b98f93b))
* normalize agent telemetry metrics ([d5d1933](https://github.com/tangemicioglu/Wardian/commit/d5d193378b2f4354e742866f1613603629c29671))
* **opencode:** prefer native windows binaries over shims ([ae239a1](https://github.com/tangemicioglu/Wardian/commit/ae239a1fdec043fb27452757f54c189879eb84fe))
* **opencode:** preserve saved theme in runtime config ([f0f6f09](https://github.com/tangemicioglu/Wardian/commit/f0f6f09ceea21ae12535420154ac363de6c2eb41))
* **opencode:** sync theme and status telemetry ([8958876](https://github.com/tangemicioglu/Wardian/commit/8958876dd276ac578ec61df67343337fb5ce3a08))
* **opencode:** wrap Windows shim launches ([87792b7](https://github.com/tangemicioglu/Wardian/commit/87792b79db647aa75828354bf9d5a2c0d00b67ff))
* resolve clippy warnings and terminal reset UX ([8c4ab67](https://github.com/tangemicioglu/Wardian/commit/8c4ab679ff39ad258c852156ab95968828931b00))
* robust agent identity, SQLite status tracking, and state recovery ([a5c3500](https://github.com/tangemicioglu/Wardian/commit/a5c35004a32993ffc3c68012f6fce0071d4c41f3))
* **runtime:** supervise Windows agent process trees ([12d8af3](https://github.com/tangemicioglu/Wardian/commit/12d8af3fbd9facc100bd4583df8bca11a2269744))
* **runtime:** supervise Windows agent process trees ([b1a27c5](https://github.com/tangemicioglu/Wardian/commit/b1a27c58f4a09c4cce65031d39632ae5d01c3244))
* **security:** patch postcss XSS and rand unsoundness (Dependabot [#3](https://github.com/tangemicioglu/Wardian/issues/3), [#4](https://github.com/tangemicioglu/Wardian/issues/4), [#5](https://github.com/tangemicioglu/Wardian/issues/5)) ([3aa85ae](https://github.com/tangemicioglu/Wardian/commit/3aa85aeb6c2d41257d4a4cb5f3b4b00fb01f87e3))
* **telemetry:** dedupe app and agent process metrics ([2209f8c](https://github.com/tangemicioglu/Wardian/commit/2209f8c8656c1beecbe8cc97c61d15ea2ffdd17f))
* **telemetry:** normalize agent resource metrics ([5787c7f](https://github.com/tangemicioglu/Wardian/commit/5787c7f92d99d8d28a0680b728b2c1106734e8b4))
* **terminal:** propagate Wardian theme changes to OpenCode ([df47f5d](https://github.com/tangemicioglu/Wardian/commit/df47f5db75dc9f9734c66b29ce25df141b13d3c4))
* **terminal:** restore Codex enter submission ([c8f322c](https://github.com/tangemicioglu/Wardian/commit/c8f322cc1495f37c1d5e95d61495e539ef4d5a03))
* **terminal:** translate codex enter into ESC+CR submit chord ([9264d80](https://github.com/tangemicioglu/Wardian/commit/9264d80a3d3990c21e4b7cf79cc1f1291cc2a7ac))
* **watchlist:** keep team drops aligned in grid ([c4e1cac](https://github.com/tangemicioglu/Wardian/commit/c4e1cace94a8cbe8e133cb456ffd7069c90a2c5f))
* **watchlist:** use one confirm for bulk delete ([2faaa6e](https://github.com/tangemicioglu/Wardian/commit/2faaa6e16a1b278b9b0470c4d20f28f3a93fd503))
* **workflows:** surface failures and optionalize timeouts ([f73065b](https://github.com/tangemicioglu/Wardian/commit/f73065baae0ed3b4232c017e13eed40a74c57288))
* **workflows:** use local timezone for scheduled trigger timestamps ([30d8092](https://github.com/tangemicioglu/Wardian/commit/30d809247a555ce18ccdbabbd9576619485bba6d))


### Documentation

* create implementation plan for provider status and resume alignment ([0b99495](https://github.com/tangemicioglu/Wardian/commit/0b99495a32092e97aea96584c470a562bba5b955))
* **plans:** add implementation plan for responsive terminal width ([ada005c](https://github.com/tangemicioglu/Wardian/commit/ada005c1f47e1ea60f0c309ceb1ff56c6abf6fab))
* promote Linux to stable support ([9fecd9c](https://github.com/tangemicioglu/Wardian/commit/9fecd9c084fffc20ed1f72e877ec3d040e5a8481))
* **readme:** restructure intro, add demo gif and early-development notice ([b4e24fa](https://github.com/tangemicioglu/Wardian/commit/b4e24fab2713ada3af82807fa17210065bd450bb))
* record bulk delete and opencode windows behavior ([9945c27](https://github.com/tangemicioglu/Wardian/commit/9945c272a1df2b587600216f77203710c65c754c))
* replace personal absolute path in real-provider e2e example ([efacbcb](https://github.com/tangemicioglu/Wardian/commit/efacbcb5b55f61d5f0417ba1379432de2a23ea1e))
* **specs:** add 022 responsive terminal width design ([c9be3ea](https://github.com/tangemicioglu/Wardian/commit/c9be3ea0192a9bcbb9eea7e8b33ee4f5d2039915))
* **specs:** add spec 024 for wardian CLI and agent command ([ad217c1](https://github.com/tangemicioglu/Wardian/commit/ad217c1a1a68f4ab1929473943c35d152b369999))
* **specs:** correct 022 to extend existing useLayoutStore ([f2129f4](https://github.com/tangemicioglu/Wardian/commit/f2129f43cdaec94ea7cb62c8ebcfcb27b2d52166))

## [0.3.0](https://github.com/tangemicioglu/Wardian/compare/v0.2.1...v0.3.0) (2026-04-20)


### Features

* add Generalist agent class as default and remove Designer class ([9fdfb10](https://github.com/tangemicioglu/Wardian/commit/9fdfb10c2c202a63f86bfa86fe72332c861ba663))
* Add GitHub Actions CI workflow for security audits, frontend quality checks, and backend testing/compilation across Windows and Linux. ([fc67bad](https://github.com/tangemicioglu/Wardian/commit/fc67bad8d35997fb8d61fc46b6bb332e336fe7df))
* add provider-agnostic issue templates ([6f9c6b9](https://github.com/tangemicioglu/Wardian/commit/6f9c6b9b0aa7f4eeefd51551996d9721bc862841))
* **agents:** add clear session action ([fab666d](https://github.com/tangemicioglu/Wardian/commit/fab666d4cb6f4acf7e473c2a727cca1ffd5fd55f))
* **agents:** add last modified ([a29efdf](https://github.com/tangemicioglu/Wardian/commit/a29efdf0523073824ad5beff1256745989ea3915))
* **backend:** centralize path resolution and improve provider discovery for multi-platform support ([bdfe883](https://github.com/tangemicioglu/Wardian/commit/bdfe883a3c266e6631ba5c969491721f30a9ed13))
* **branding:** replace logo with simplified variants and restore SVG assets ([5104fe7](https://github.com/tangemicioglu/Wardian/commit/5104fe766fa91f498add8495e96ae9a4c6c5672a))
* **classes:** migrate to bulk 'Reset All Prompts' functionality ([4100bea](https://github.com/tangemicioglu/Wardian/commit/4100beaa77aa355341e590dc1f279709aa88995e))
* **commands:** implement copy to clipboard for quick prompts ([#103](https://github.com/tangemicioglu/Wardian/issues/103)) ([4e294d3](https://github.com/tangemicioglu/Wardian/commit/4e294d3e2405f8add117ec335968e6807dd0daf7))
* **commands:** implement copy to clipboard for quick prompts ([#103](https://github.com/tangemicioglu/Wardian/issues/103)) ([48e97cd](https://github.com/tangemicioglu/Wardian/commit/48e97cdfb33972574cc8569b54d8f80ef81816a5))
* **engine:** add role_mappings to WorkflowDefinition for role-based agent dispatch ([f5d227d](https://github.com/tangemicioglu/Wardian/commit/f5d227da2225d63f702f704e8f4a4dd029f10fb9))
* **engine:** add TurnCompleted event to AgentEvent for reliable workflow turn detection ([8ac0a03](https://github.com/tangemicioglu/Wardian/commit/8ac0a03f59b074b61e5c5ecdf6e081a1acf887a3))
* **engine:** auto-migrate existing workflows to role-based agent mapping ([a2b45ed](https://github.com/tangemicioglu/Wardian/commit/a2b45ed7f86be7ad45f5a0a990613c04d8638a91))
* **engine:** replace cron with calendar-style scheduler, add role-based agent mapping ([d2dd628](https://github.com/tangemicioglu/Wardian/commit/d2dd628cc4e4425c3776cbdc7426a6cbdbced672))
* **engine:** resolve agent roles from workflow role_mappings with agent_id fallback ([c83a988](https://github.com/tangemicioglu/Wardian/commit/c83a988191d276322630470a27ee6a77f188f76b))
* **explorer:** add local filesystem open action ([99f9284](https://github.com/tangemicioglu/Wardian/commit/99f92848a004870a38f60ad6c1e82ab19bb5fefd))
* **explorer:** enhance ui layout, readable folders, and resolve agent paths ([faa41c1](https://github.com/tangemicioglu/Wardian/commit/faa41c11bb7fac823c95398a4fb67404c4a31808))
* **explorer:** git file color coding in explorer view ([3f6ed93](https://github.com/tangemicioglu/Wardian/commit/3f6ed9333e72df5ce1e15466b0439a514742990b))
* **explorer:** implement File Explorer Sidebar Tab ([3e8b43e](https://github.com/tangemicioglu/Wardian/commit/3e8b43e40f2e868ebca473e56abe66854ed9519d))
* filter Dashboard and Grid views by active watchlist ([236092b](https://github.com/tangemicioglu/Wardian/commit/236092b023bc96e582c1505c0b7aacf06871e662))
* **git:** add commit history to source control panel ([1fa2c57](https://github.com/tangemicioglu/Wardian/commit/1fa2c57285b39ae2f31fc1fcf223aabb354c04af))
* **git:** add source control panel with worktree action UX ([34d682d](https://github.com/tangemicioglu/Wardian/commit/34d682d544048984a9b62673a0dffdf97ec83772))
* **grid:** implement synchronized track-based grid with tactile resizing and flush layout ([0b5ea2b](https://github.com/tangemicioglu/Wardian/commit/0b5ea2b4b50ec02f2918818c497245583eb1045f))
* **grid:** refine gutter visuals and fix track calculation logic ([4260343](https://github.com/tangemicioglu/Wardian/commit/4260343babcd5dd264032f1ac971a5b3d0544655))
* **grid:** Synchronized Grid Layout with Tactile Resizing ([9bdacd7](https://github.com/tangemicioglu/Wardian/commit/9bdacd7d118d587f4d9b66b9f9ae712c3e6afb05))
* implement autonomous shell and script workflow nodes with IO separation and security validation ([c131f56](https://github.com/tangemicioglu/Wardian/commit/c131f565acb8ac5c8f97143923207bcfd972e564))
* implement core workflow engine, execution state types, and scheduled run management system ([65a3ab9](https://github.com/tangemicioglu/Wardian/commit/65a3ab9ccf82f6f9d5e2bd204b44601e7b23675d))
* implement light mode, terminal theming, and transparent logo ([73b2ead](https://github.com/tangemicioglu/Wardian/commit/73b2eadd8593900d3bbb1be60283c6787e2883d6)), closes [#46](https://github.com/tangemicioglu/Wardian/issues/46)
* implement Loop node with cyclic execution, UI validation, and run safety ([8ab39b5](https://github.com/tangemicioglu/Wardian/commit/8ab39b59fca80075467f0119950a94c350710595))
* implement mouse-based drag-and-drop and unified selection in main views; fix terminal interaction issues ([c62417a](https://github.com/tangemicioglu/Wardian/commit/c62417a0ea4adb08a758313422b7b2696665de04))
* implement UI placeholders for main stage and sidebar views ([9bd440b](https://github.com/tangemicioglu/Wardian/commit/9bd440b3e21464830561161d85ea28085eec6ead))
* implement workflow builder mockup version ([811ecfc](https://github.com/tangemicioglu/Wardian/commit/811ecfc69e237009ea0d03d5458249974006190b))
* improve Codex provider, workflow engine, and agent terminal infrastructure ([7c65319](https://github.com/tangemicioglu/Wardian/commit/7c65319168f98e9fe19e1f383612a48c0ab38cd9))
* improve workflow engine, script error detection, and canvas centering. Closes [#37](https://github.com/tangemicioglu/Wardian/issues/37) ([f45fc52](https://github.com/tangemicioglu/Wardian/commit/f45fc529722b2489e33927a889442c908082f1ee))
* Initial commit - Wardian v0.1.0 ([7b7c1d5](https://github.com/tangemicioglu/Wardian/commit/7b7c1d56d1d9ae7cc59cd7b84d4fa0f0ac4bc639))
* **library:** add Assign Skill modal with target selection ([a0cbe56](https://github.com/tangemicioglu/Wardian/commit/a0cbe563e24ee0f41eeaf0ec591927d810fe8d48))
* **library:** add auto-patch functionality for gemini skills ([88747ec](https://github.com/tangemicioglu/Wardian/commit/88747ec7ea6d17b301f48785435451bb2e15945c))
* **library:** display and manage existing skill deployments ([ead174c](https://github.com/tangemicioglu/Wardian/commit/ead174c1fa06cb923ad82e28ee9b7684fe008021))
* **library:** implement filesystem-based skill deployment ([f638ceb](https://github.com/tangemicioglu/Wardian/commit/f638ceb5b603593ddfcfcbbf7c300af09fdd53c2))
* **library:** implement main library view and quick prompt injection ([f86e119](https://github.com/tangemicioglu/Wardian/commit/f86e119035324f44f5d6b4ece76991bd22f83773))
* **library:** improve command panel quick prompt UX ([3c86d8c](https://github.com/tangemicioglu/Wardian/commit/3c86d8c59b5160791dab67ba7a4b6639c6b3a529))
* **library:** improve command panel quick prompt UX ([f726b03](https://github.com/tangemicioglu/Wardian/commit/f726b03bee03c96b30e321d5d87c672108bebba1))
* **library:** improve library grid UX ([c628f72](https://github.com/tangemicioglu/Wardian/commit/c628f72edc3f543f80e4e02dcd6884f40411672b))
* **library:** refine UI terminology and add run actions ([830eeae](https://github.com/tangemicioglu/Wardian/commit/830eeae099a5a47cc33e1f841a8587b10e4388a0))
* **library:** unify default and custom class lists to share skill management UI ([462e12a](https://github.com/tangemicioglu/Wardian/commit/462e12a8bc4f7b91b63d3a3d6aecc3298afb5944))
* migrate agent data and configurations to ~/.wardian cross-platform convention ([bb4a322](https://github.com/tangemicioglu/Wardian/commit/bb4a3229492785fb0928c621b3389311056cb316))
* **migration:** add migrate_home_layout() with schema version tracking and copy-then-delete semantics ([d32193f](https://github.com/tangemicioglu/Wardian/commit/d32193f4a7dcbe96f1bfa5f2e2a70401b97f6526))
* **migration:** run migrate_home_layout() at startup before Tauri builder ([7bffe36](https://github.com/tangemicioglu/Wardian/commit/7bffe36065fda9cb4f5a05523bdbffc4e4b82bf6))
* **migration:** update shell_settings.json path to settings/shell.json ([afb9fe7](https://github.com/tangemicioglu/Wardian/commit/afb9fe76a9077dfcea3d6c28e3618a0c9d6d1e55))
* **migration:** update wardian_state.json path to settings/state.json ([c8b3d26](https://github.com/tangemicioglu/Wardian/commit/c8b3d2634cd0ceff1d2b1debba3c86ef618f9ff2))
* **migration:** update watchlist path to watchlists/index.json ([2aa7cdb](https://github.com/tangemicioglu/Wardian/commit/2aa7cdb376cb90f746ef6719c554fb0684562c5e))
* **migration:** update workflow_logs/ to logs/workflows/ and scheduled_runs.json to scheduled_workflows.json ([afe693e](https://github.com/tangemicioglu/Wardian/commit/afe693e80e5906d46a6c42c5d32ddfcc48625e46))
* **navigation:** remove redundant sidebar collapse arrows and centralize control in top bar, resolving github issue 83 ([625dcc9](https://github.com/tangemicioglu/Wardian/commit/625dcc95b865bdddab40b67110cc710c188fc59e))
* **opencode:** implement status detection and query count tracking ([8c8b1db](https://github.com/tangemicioglu/Wardian/commit/8c8b1dbd7eaab430346a48b9f1abde8cde6b7fac))
* **prompts:** upgrade and generalize default agent classes ([0d36ec6](https://github.com/tangemicioglu/Wardian/commit/0d36ec6d54114e9bceec0362bb46906cbe44bc6a))
* **prompts:** upgrade and generalize default agent classes ([6906f77](https://github.com/tangemicioglu/Wardian/commit/6906f77101ddd574274ebe1ab234bdfb3af719bc))
* **providers:** add codex habitat and status support ([c22824f](https://github.com/tangemicioglu/Wardian/commit/c22824fbbde0fa6b4327801d5066363d9f828ce2))
* **providers:** add codex support and stabilize agent status ([56aa47a](https://github.com/tangemicioglu/Wardian/commit/56aa47aa59a404dcffecf35ac9e47e117645289f))
* **providers:** add OpenCode and harden terminal runtime ([5a52541](https://github.com/tangemicioglu/Wardian/commit/5a525418360cb0b8651dfbd38098619b8424471f))
* **providers:** add opencode support ([aa7d6ca](https://github.com/tangemicioglu/Wardian/commit/aa7d6ca53b857bb3f89adbdd75528486ae48a746))
* **providers:** complete Claude Code integration with status tracking and advanced settings ([44f40c7](https://github.com/tangemicioglu/Wardian/commit/44f40c7a00a3202908de49435402a42b4899a60b))
* **providers:** implement generic AgentProvider architecture resolving [#64](https://github.com/tangemicioglu/Wardian/issues/64) ([b1df0ec](https://github.com/tangemicioglu/Wardian/commit/b1df0ec4dbb3b97156d3a1f42bd67275467a87f3))
* release v0.1.2 - Refactor agent panels, standardize ListEditor UI, and implement path validation ([15d9a58](https://github.com/tangemicioglu/Wardian/commit/15d9a589faee9eb57b8e48241dbd93e5409533a7))
* **release:** add automated multi-OS release pipeline ([01b5cda](https://github.com/tangemicioglu/Wardian/commit/01b5cdab38f17dadbee08083207d11ce570b0eda))
* **runtime:** add unified shell selection ([5a1d92e](https://github.com/tangemicioglu/Wardian/commit/5a1d92e464bb546355541cc245e72e128bb760f6))
* **runtime:** add unified shell selection ([61082ba](https://github.com/tangemicioglu/Wardian/commit/61082ba800e45d04f67cb3e1538a8c0d8d79488a))
* **scheduler:** add ScheduleDefinition and ScheduledRun data models ([e432afb](https://github.com/tangemicioglu/Wardian/commit/e432afba5af24c083a8932af3dbe1e638c22d028))
* **scheduler:** friendly schedule labels, delete button, and bridge cron triggers to scheduler ([527fc83](https://github.com/tangemicioglu/Wardian/commit/527fc83aebedf911c563ee1fc442bebf7b5588fb))
* **scheduler:** scheduled run persistence and Tauri CRUD commands ([d8cbca9](https://github.com/tangemicioglu/Wardian/commit/d8cbca971891316b61736b87b2a410e82e7572fe))
* **scheduler:** unified heartbeat scheduler reads scheduled_runs.json every 30s ([5c40598](https://github.com/tangemicioglu/Wardian/commit/5c40598d469f6f783309af98a212143c08b581a3))
* **session:** refine persistence policy and add source control panel ([196ea5a](https://github.com/tangemicioglu/Wardian/commit/196ea5a6028130c6271fe847a754089111a1d1aa))
* setup GitHub Actions CI and PR template ([5a03e71](https://github.com/tangemicioglu/Wardian/commit/5a03e714e817a423d7c6e71bfd3ab58e80d58f69))
* synchronize selection between watchlists and main Grid/Dashboard views ([a672e4e](https://github.com/tangemicioglu/Wardian/commit/a672e4e81c9354a7694b664182972f03d7ffb3f6))
* **testing:** add comprehensive E2E test infrastructure with 15 core feature tests ([904adff](https://github.com/tangemicioglu/Wardian/commit/904adff08d19c7cb17fef9e474d6b2adf9ed70b2))
* **testing:** add comprehensive E2E test infrastructure with 15 core feature tests ([7e5e7e5](https://github.com/tangemicioglu/Wardian/commit/7e5e7e5df43d41cc053f59113d15548592555adc))
* **testing:** add native tauri e2e harness ([d803389](https://github.com/tangemicioglu/Wardian/commit/d803389f6c6909ea9c39690224d39dbe7d2db4e7))
* **testing:** implement automated testing infrastructure with mock provider ([0106af2](https://github.com/tangemicioglu/Wardian/commit/0106af2f3d872114af1ae83821771c9be02de396))
* TradingView-style watchlist sidebar with mouse-based drag-drop, context menus, multi-list membership, and persistent storage ([d5948f1](https://github.com/tangemicioglu/Wardian/commit/d5948f1d31ff77da7f469622266c1d7db0c1cf0f))
* **ui:** abstract agent context menu and apply to grid view top bar ([ba2d75d](https://github.com/tangemicioglu/Wardian/commit/ba2d75dadebc063de959b9c1da1e06426825879b))
* **ui:** add custom styled scrollbars to dashboard and grid views ([46f08b3](https://github.com/tangemicioglu/Wardian/commit/46f08b369809a2413c24e553ca8bc884f5fdce46))
* **ui:** add macOS native traffic light window controls ([f82f29f](https://github.com/tangemicioglu/Wardian/commit/f82f29f721486fe8f31d7e37bff2ee4ac8717160))
* **ui:** refactor header layout, adjust tab sizing, and update sidebar icons ([a96d5a4](https://github.com/tangemicioglu/Wardian/commit/a96d5a4562ff87f496b62f10a2a004f855644a0f))
* **ui:** standardize semantic theming and refine color highlights ([bc68bca](https://github.com/tangemicioglu/Wardian/commit/bc68bca7a75408cca18d439b81b29c1b4c713160))
* Update agent Off state filtering, colors, and explicit status text ([ddf1561](https://github.com/tangemicioglu/Wardian/commit/ddf15615165d5dbd1a70ffe244909f5bd074b529))
* **watchlist:** add ColumnPicker popover component ([2ab9293](https://github.com/tangemicioglu/Wardian/commit/2ab9293232448c84802eea03e01c25df5e0ec68e))
* **watchlist:** add formatUptime, formatRelativeTime, cycleSort, sortAgents utilities ([6e4cfa0](https://github.com/tangemicioglu/Wardian/commit/6e4cfa020c50584028c60c86d969322a5b1e39b1))
* **watchlist:** add gear column picker, dynamic grid, sortable headers, optional column cells ([0e0a265](https://github.com/tangemicioglu/Wardian/commit/0e0a265beba53caf8d02d01448dca405f9032350))
* **watchlist:** add load/save commands for watchlist prefs and agent interactions ([3699bec](https://github.com/tangemicioglu/Wardian/commit/3699bec13e2fcf32d8a1237c17507819c9e0d68b))
* **watchlist:** add prefs and interactions state to App.tsx, record last-queried on sendCommand ([86b8534](https://github.com/tangemicioglu/Wardian/commit/86b853439e5ca71600b24886f445cb18088d5d87))
* **watchlist:** add WatchlistPrefs and AgentInteractions types ([50075d0](https://github.com/tangemicioglu/Wardian/commit/50075d0bb3bf02bce9a271f2f5bcd43577fca6a2))
* **watchlist:** customizable columns, sortable headers, FS restructure, session persistence ([61aa9a6](https://github.com/tangemicioglu/Wardian/commit/61aa9a6d49f03beef1b8698421d3305e4f015aac))
* **watchlist:** make Agent column sortable by name ([1093446](https://github.com/tangemicioglu/Wardian/commit/1093446b674beca80824622016d36bf7eec290ce))
* **watchlist:** make status/query-count toggleable, fix ColumnPicker background opacity ([fc3d0a6](https://github.com/tangemicioglu/Wardian/commit/fc3d0a61dfe9430f9344b21840d792456633d579))
* **watchlists:** add agent teams ([e37126b](https://github.com/tangemicioglu/Wardian/commit/e37126bcf822b743013eee6bfbf7e42bddef11b3))
* **watchlists:** add agent teams ([888253e](https://github.com/tangemicioglu/Wardian/commit/888253e41560089ee47a62fa750d440c2da59f55))
* **watchlist:** wire prefs and interactions into AgentWatchlist from App.tsx ([b059cd9](https://github.com/tangemicioglu/Wardian/commit/b059cd9a5e58c1b03dbb271a5e1c9f6e3325ff09))
* **workflow:** implement auto-save on run, neutral reset UI, and snappy centering ([eac37fb](https://github.com/tangemicioglu/Wardian/commit/eac37fba02af0c99016df4b8ac09eab45552d4a3))
* **workflow:** implement dynamic trigger and node parameters ([e8d6915](https://github.com/tangemicioglu/Wardian/commit/e8d691506d27a3ffb0e6dc95a088b2825645fcab))
* **workflow:** implement workflow sidebar UI and panic toggle backend connection ([279a705](https://github.com/tangemicioglu/Wardian/commit/279a705d4aede08872e87fcdbdb22a9805bc47bc))
* **workflows:** headless execution fixes, runtime agent roles, and sidebar improvements ([0f5828c](https://github.com/tangemicioglu/Wardian/commit/0f5828cae9da910bfd1a2ef346797952712f7afe))
* **workflows:** make session persistence explicit ([2464f72](https://github.com/tangemicioglu/Wardian/commit/2464f723ef2eedea93b755bf2d154488aa981313))
* **workflows:** redesign sidebar with reordering, governance controls, and unit tests ([d636517](https://github.com/tangemicioglu/Wardian/commit/d636517b6db9a7e09a2c2c064f11d44bf46ee203))
* **workflows:** upgrade scheduler engine with recurrence rules ([32f86b6](https://github.com/tangemicioglu/Wardian/commit/32f86b6466ccf33cf9b4d0a01f94fd9cac99933c))
* **workflows:** upgrade scheduler engine with recurrence rules and ui parity ([ae0ca05](https://github.com/tangemicioglu/Wardian/commit/ae0ca05a31385d1ede86ec6fb52cdac719b7c9c9))


### Bug Fixes

* address all Copilot review findings ([46441ac](https://github.com/tangemicioglu/Wardian/commit/46441acced82d9b08d42e4eabb69d27db62cdf79))
* **agent:** auto-create and inject private agent folder on spawn ([7b57296](https://github.com/tangemicioglu/Wardian/commit/7b57296857ac6200fd88a28d4d369ce32e0a685a))
* **agents:** add regular session persistence override ([5a45c00](https://github.com/tangemicioglu/Wardian/commit/5a45c0082c900b609e14212e6fe6d53e95885653))
* **agents:** automatically inject private agent folder into include paths ([40ffbc0](https://github.com/tangemicioglu/Wardian/commit/40ffbc0b2467ea3a8b082e55c5d6e168eaf3c1ab))
* **agents:** resolve gemini init failure and correct idle status polling ([3f78b0e](https://github.com/tangemicioglu/Wardian/commit/3f78b0e83b3cf4ae9a0bff703f49495ac37e72db))
* **agents:** resolve gemini init failure and correct idle status polling ([a689b31](https://github.com/tangemicioglu/Wardian/commit/a689b31d7c8ed179a34940c185a99a211ed816c3))
* **agents:** resolve lint warnings, fix UI state sync, and re-apply session fixes ([ce6ff91](https://github.com/tangemicioglu/Wardian/commit/ce6ff917f94a3b8275669317ddac3f7ae081845d))
* **agents:** restore session ID retrieval and fix Windows headless execution ([f450a0a](https://github.com/tangemicioglu/Wardian/commit/f450a0a3e8899904c29ed81c7e24a89cf4d3cfc4))
* **agents:** return interrupted sessions to idle ([9f06d9f](https://github.com/tangemicioglu/Wardian/commit/9f06d9f7e59f802f2b27de75f2e9bd96464367d6))
* **agents:** stabilize claude and codex status handling ([da965ce](https://github.com/tangemicioglu/Wardian/commit/da965ce6ef573844c29622360186ce6e926c99a4))
* **backend:** align session/resume IDs and fix binary resolution in agent spawning ([55ec892](https://github.com/tangemicioglu/Wardian/commit/55ec89224750bad0726ac5cf0cd5797ab1675f9c))
* **backend:** resolve agent spawn failures on macOS ([b2370e6](https://github.com/tangemicioglu/Wardian/commit/b2370e62aa3d1518ba877b907c678665acd4a27b))
* **backend:** robustly parse headless session ID from stdout ([1d8d373](https://github.com/tangemicioglu/Wardian/commit/1d8d3737212a468ea6386fc8847fc88d3363f71e))
* **backend:** wait for result event before resuming headless session ([80d91fd](https://github.com/tangemicioglu/Wardian/commit/80d91fdbe96b7d1c2c84cc8e65fafcc989f0e5ac))
* **build:** gate Windows-only deps behind cfg(windows) for macOS support ([41c5a85](https://github.com/tangemicioglu/Wardian/commit/41c5a858a02904a8233146be940713fe5b6c035f))
* change terminal maximization from duplicate component to CSS-based fullscreen to preserve scrollback and global map ([d10c184](https://github.com/tangemicioglu/Wardian/commit/d10c18439f139b7d5932936b79ae1edd8b936f5b))
* **ci:** drop libappindicator3-dev (Tauri 1) conflicting with ayatana ([e79509d](https://github.com/tangemicioglu/Wardian/commit/e79509d54afc99f1c669463581c83c4814e49701))
* **claude:** stabilize status detection ([7d7f1a3](https://github.com/tangemicioglu/Wardian/commit/7d7f1a37e6255ef254abf5fd85435a47df18af1f))
* **clippy:** collapse guarded match arms in manager ([944dc09](https://github.com/tangemicioglu/Wardian/commit/944dc091b9d9bc30006e6313c79296f1d50b4cb3))
* **clippy:** deref instead of clone on Copy type Option&lt;SystemTime&gt; ([bde0a6f](https://github.com/tangemicioglu/Wardian/commit/bde0a6f4504b407a6081ac2e457570ca854c4fe3))
* **clippy:** use &Path instead of &PathBuf in migration fn signatures ([21a2706](https://github.com/tangemicioglu/Wardian/commit/21a2706d657a2326c17fd2b6bb654702607160ce))
* **codex:** Fix codex prompt insertion ([82d0e0b](https://github.com/tangemicioglu/Wardian/commit/82d0e0b27867eeaa6ce362231ea0cce6891c636b))
* deduplicate query count, gate debug hook, fix idle threshold ([83bce69](https://github.com/tangemicioglu/Wardian/commit/83bce69891ebd02a59fe7b4dbe4c52cc0371dae4))
* **engine:** reliable agent node turn detection, provider-aware headless fallback, unified response flattening ([6c02663](https://github.com/tangemicioglu/Wardian/commit/6c02663d815929aee77505ae2b503278371812ae))
* **explorer:** use file explorer icon for root reveal ([84c4d92](https://github.com/tangemicioglu/Wardian/commit/84c4d92764f94fbbbb2be777f1ab29375eba5eab))
* **grid:** ensure resize gutters span full scroll height ([807d373](https://github.com/tangemicioglu/Wardian/commit/807d373c1176d292b76bad3ed21bb7a0b34c24d3))
* **grid:** FIx maximize behavior ([e843a1f](https://github.com/tangemicioglu/Wardian/commit/e843a1f24fd78e41dcbf120bdb1a14c77d6f0325))
* **grid:** improve scroll behavior and gutter visuals ([ef3d872](https://github.com/tangemicioglu/Wardian/commit/ef3d8727cd567cd7e8e7afa4d6b61360a2128a45))
* **grid:** remove flex-1 from GridView to prevent vertical gutter clipping ([ca7622b](https://github.com/tangemicioglu/Wardian/commit/ca7622b6b5f8640f3844219739006012251acdc1))
* **grid:** remove unused container variable in GridView tests ([bc0b58e](https://github.com/tangemicioglu/Wardian/commit/bc0b58e14210ce61a3f9ceea2d5af53e62165dc9))
* **grid:** resolve final linter error and update test expectations ([996b661](https://github.com/tangemicioglu/Wardian/commit/996b66114ad2e333895a1b7c316f0c3aa66936dd))
* **grid:** resolve linter errors and move reset grid to context menu ([54eb812](https://github.com/tangemicioglu/Wardian/commit/54eb812e4b4e7878f31159b9940095ddda24f066))
* **grid:** resolve linter errors in GridView and AgentWatchlist ([792f3bf](https://github.com/tangemicioglu/Wardian/commit/792f3bfcd2679df37cc9c2456f0efb17e7f011b6))
* **grid:** use absolute positioning for guide lines to support scrollable content ([2764772](https://github.com/tangemicioglu/Wardian/commit/2764772643385f1d6d7d0c13680b5735e41d856b))
* **habitat:** require provider session ids ([48344d6](https://github.com/tangemicioglu/Wardian/commit/48344d66e1a8f9e4048c6dcb34ae3f504a7ccf12))
* **library:** decouple prompt and skill state in library store ([1583b83](https://github.com/tangemicioglu/Wardian/commit/1583b83e5df6353512dd3d2d3409ba907529ec3e))
* **library:** resolve activeTab jumping and add Assign Prompt modal ([506462a](https://github.com/tangemicioglu/Wardian/commit/506462ade06c3ae4a1add850e6d194a4e7333ff3))
* **opencode:** restore TUI telemetry and session continuity ([c43613e](https://github.com/tangemicioglu/Wardian/commit/c43613ee43c5268dffa167ca8724153e48c3c797))
* **opencode:** restore TUI telemetry and session continuity ([119f8dc](https://github.com/tangemicioglu/Wardian/commit/119f8dc9125fa15516acfd16a0a6ad4534c5b930))
* **opencode:** stabilize tui runtime and prompt delivery ([86c6518](https://github.com/tangemicioglu/Wardian/commit/86c65184b06ece3e16c0569b554906e3ccfb695b))
* **opencode:** use project arg for interactive sessions ([5a0dac0](https://github.com/tangemicioglu/Wardian/commit/5a0dac0c2df1eb43d0012a6f5c98621147cecd22))
* **orchestration:** eliminate zombie subprocess leakage ([b08fe99](https://github.com/tangemicioglu/Wardian/commit/b08fe999b79f1195a71086a402e6d18101081c76))
* **providers:** address opencode review feedback ([db61fb9](https://github.com/tangemicioglu/Wardian/commit/db61fb9642b441db48622f2d29f4f34320e6d51a))
* **providers:** stabilize codex runtime and workflow ui ([b87be49](https://github.com/tangemicioglu/Wardian/commit/b87be491b152156faf4758b171513f24e1d3bdc3))
* **release:** strip package-name prefix from release tags ([3ac7d04](https://github.com/tangemicioglu/Wardian/commit/3ac7d048f22c2b545a4228f48d4fbbf3e453cfe6))
* **release:** strip package-name prefix from release tags ([9a6e37a](https://github.com/tangemicioglu/Wardian/commit/9a6e37a56e88d6754a8bbad39f168a5449e0f8bc))
* Remove provider bootstrap ([ca7149c](https://github.com/tangemicioglu/Wardian/commit/ca7149c53257c46d994979df548dee7bbbc8cb7a))
* restore query_count increment on OpenCode submit (single source) ([41e9503](https://github.com/tangemicioglu/Wardian/commit/41e95035b2ecdee69dbb80e58df3092e330df706))
* **review:** address grid maximize and workflow shell coverage ([911bebf](https://github.com/tangemicioglu/Wardian/commit/911bebfdee5ae34219f46bdf7a7ec8ad395a8eef))
* **review:** address PR feedback on git and settings flows ([daeb2c5](https://github.com/tangemicioglu/Wardian/commit/daeb2c578f36c8b98b6b2ad99a550379936884fd))
* **review:** address scheduler and status feedback ([d6ccf92](https://github.com/tangemicioglu/Wardian/commit/d6ccf92008ae4c9e7a372fe6471dd1d4eddd7f82))
* **runtime:** preserve provider args in git bash ([5607d39](https://github.com/tangemicioglu/Wardian/commit/5607d39000b927a2c2f1f17304040abb9f101182))
* **runtime:** resolve cross-platform compile issues ([e285ace](https://github.com/tangemicioglu/Wardian/commit/e285acec7650c2b8bd96e3a78efc8a066b69f2ed))
* **session:** refine resume behavior and settings UX ([617691f](https://github.com/tangemicioglu/Wardian/commit/617691f2f2050432b104bb90921daf73cf778332))
* **sidebar:** preload library and workflows ([95a4df2](https://github.com/tangemicioglu/Wardian/commit/95a4df28cdef6196f6602846488c17244dd34f94))
* terminal deadlock fixes - focus filter, event-based IO, output batching, smart scroll ([1248fbd](https://github.com/tangemicioglu/Wardian/commit/1248fbd0f0b69df62d3fe89069e2c62ca9bafe76))
* terminal freeze and corruption by gating resize/move behind window events and adding dimension guards ([70a3507](https://github.com/tangemicioglu/Wardian/commit/70a3507cc1d0b66f907063949d5ef05384e94ce5))
* **terminal:** harden provider rendering and scrollback ([532e494](https://github.com/tangemicioglu/Wardian/commit/532e494ae719fa6dcf9c61862c49d4e96f515bd0))
* **terminal:** resolve ConPTY deadlocks & maximize bugs, rename Coordinator ([ee1b929](https://github.com/tangemicioglu/Wardian/commit/ee1b9294fbd760eb4f9acf216341724a6ac0a78a))
* **test:** update test name from Command Center to Command ([dd1a522](https://github.com/tangemicioglu/Wardian/commit/dd1a522376fd99af468d124c319776f895113485))
* **titlebar:** toggle maximize button icon based on window state ([9071c2a](https://github.com/tangemicioglu/Wardian/commit/9071c2a12805cb7cb5e63e36cada5807a876aab4))
* **ui:** mathematically restructure 1080p center grid density to eliminate Gem cli 65-column TUI wrap clipping and restore v-scroll, maximize window on launch ([aa3730a](https://github.com/tangemicioglu/Wardian/commit/aa3730a8fc337a19ba95f38edc8caff1489dfb20))
* **ui:** replace window.confirm with custom centered dialog ([fe5ebc8](https://github.com/tangemicioglu/Wardian/commit/fe5ebc8a6c29e2bab6144b640d8cd9eb5ef49c0e))
* **ui:** unify agent status rendering and ensure reliable initialization timestamps ([c7235b2](https://github.com/tangemicioglu/Wardian/commit/c7235b2f1a8e85fd64a0bd01cb24f767f89e1fbc))
* **ui:** use startDragging() for titlebar drag on macOS ([53e4262](https://github.com/tangemicioglu/Wardian/commit/53e426220bd554e6e60e573e90e59a898acc4d36))
* update test for 6s idle threshold ([86bf860](https://github.com/tangemicioglu/Wardian/commit/86bf8602b4fc7d524a6d1ccd52024f6a7057bab8))
* Update watchlist behavior to work with new paused state and resolve [#36](https://github.com/tangemicioglu/Wardian/issues/36) ([b26432c](https://github.com/tangemicioglu/Wardian/commit/b26432c0a05d997a778dc1e2f6eec81f878d99e2))
* Update watchlist behavior to work with new paused state and resolve [#36](https://github.com/tangemicioglu/Wardian/issues/36) ([7e3a205](https://github.com/tangemicioglu/Wardian/commit/7e3a2056a8fb374bb4fcbcfd2a9d08a612d0232a))
* View switching keeps terminal history ([85c7d80](https://github.com/tangemicioglu/Wardian/commit/85c7d80018e35eacc1be200a7f29c10b3b181ed4))
* **watchlist:** clamp name column with minmax, reduce optional column widths ([13a7b16](https://github.com/tangemicioglu/Wardian/commit/13a7b16351273a707fe8a12bbe6abe1a27d90410))
* **watchlist:** merge loaded prefs with defaults so new columns always appear ([f112f48](https://github.com/tangemicioglu/Wardian/commit/f112f4819edfa95e54d3d1c17252cd8998bb8447))
* **watchlist:** replace arrow sort indicators with border cue, reclaim column width ([626ca14](https://github.com/tangemicioglu/Wardian/commit/626ca14b8dabec3da40a3eca42239fc1db188b76))
* **watchlists:** address agent team review feedback ([1abe52f](https://github.com/tangemicioglu/Wardian/commit/1abe52fe7002c67ba8220b9e6d59a0de484c27d1))
* **watchlist:** track last-queried via query_count delta, fix column width alignment ([da5d9e3](https://github.com/tangemicioglu/Wardian/commit/da5d9e3784c4ec2a71523797352e77c0b832bd36))
* **watchlist:** widen provider column to fit sort arrow ([134bfcf](https://github.com/tangemicioglu/Wardian/commit/134bfcf6d3fe2026614bc56f90efd2642ed6a01c))
* **windows:** hide background shell windows ([b63f757](https://github.com/tangemicioglu/Wardian/commit/b63f757ea52a6f678d02ac903d9b5f5274cf2aa2))
* **workflow:** restore input_schema logic and update block defaults ([0167688](https://github.com/tangemicioglu/Wardian/commit/016768860b3e9ed08e21e1ea0b9c6590773445eb))
* **workflows:** decouple scheduled run status by instance ([f4b219c](https://github.com/tangemicioglu/Wardian/commit/f4b219c237dfdb9a577fd6153936a37a26fe3b91))
* **workflows:** emit Tauri event upon background schedule deletion to avoid stale UI state ([4b579b2](https://github.com/tangemicioglu/Wardian/commit/4b579b2cb460a2d3157a8ccc0dcf616d4c4f66f5))
* **workflows:** isolate scheduled run status per instance ([5383a2b](https://github.com/tangemicioglu/Wardian/commit/5383a2b0d8ab189b7e17059add48acfcadb63f3d))
* **workflows:** stabilize scheduled monitoring ([acf5690](https://github.com/tangemicioglu/Wardian/commit/acf5690e49f7f4723b19698b88b46f90fcddc476))
* **workflows:** stabilize scheduler and runtime execution paths ([67a8df7](https://github.com/tangemicioglu/Wardian/commit/67a8df75c5512c5012695354ca4acd1ecc2f6a6c))


### Documentation

* add comprehensive documentation and update README with provider, platform, and feature details ([80826b1](https://github.com/tangemicioglu/Wardian/commit/80826b15c4949b6491ea4391a5597ac8ae414b15))
* add CONTRIBUTING.md and update agent instructions for PRs ([560e016](https://github.com/tangemicioglu/Wardian/commit/560e01677a2204044e5ed0408b1f5bd551e45120))
* add Download section to README ([a7a1f3f](https://github.com/tangemicioglu/Wardian/commit/a7a1f3f43f3b69fac022a600fea5d14c097fc0fc))
* add README, MIT license, update .gitignore ([16513cd](https://github.com/tangemicioglu/Wardian/commit/16513cd2949045b5fc0d8d20a9d511a6a8219da0))
* add Specs 005 and 006 for navigation and explorer view ([3ce9509](https://github.com/tangemicioglu/Wardian/commit/3ce95098a5d7ad0f42755c8b4ea6746fbe9379f4))
* **adrs:** update index for clarity and consistency ([d3b3428](https://github.com/tangemicioglu/Wardian/commit/d3b3428ad443143fd118bdcaef488dd6a1118050))
* **agents:** include all 10 default roles in roles.md ([9530eac](https://github.com/tangemicioglu/Wardian/commit/9530eac20165a3be533d421ed38fdea1795cb76f))
* **changelog:** backfill entries for 0.1.0 through 0.2.1 ([7e31373](https://github.com/tangemicioglu/Wardian/commit/7e3137329bd9d9c098f3927dddadde810460b979))
* **changelog:** backfill prior version entries + fix CI apt conflict ([adec661](https://github.com/tangemicioglu/Wardian/commit/adec661d9d447d1fa9e7fb26f1d2aff601fc541a))
* clean up readme and update feature list ([6e09094](https://github.com/tangemicioglu/Wardian/commit/6e09094d6b21eff178fb30c1508e3343a0dd7686))
* comprehensive update of user manual and guides ([8b92c62](https://github.com/tangemicioglu/Wardian/commit/8b92c62191c207d3b0776e15957cab5db1779c7d))
* expand user and developer documentation coverage ([fababd4](https://github.com/tangemicioglu/Wardian/commit/fababd449383f2065b2a448ad8d9ea555bc82a95))
* Fix outdated info ([436bc77](https://github.com/tangemicioglu/Wardian/commit/436bc7700547ae7e61ba6f11db6adbfad8dcc7b3))
* **gemini:** simplify pre-commit checklist and clarify naming conventions ([b436249](https://github.com/tangemicioglu/Wardian/commit/b4362497be9fda363b6c0eb10a4fc3b777e7e2ab))
* implement comprehensive architecture documentation, ADRs, and user guides ([3499823](https://github.com/tangemicioglu/Wardian/commit/3499823d59138e2dc20bc9ebbf42be1385210c9d))
* mark library system ADR as implemented ([9c4c13d](https://github.com/tangemicioglu/Wardian/commit/9c4c13dc38bcd331a4a0b240617e71e960be850c))
* **plans:** add release system implementation plan ([a78fafb](https://github.com/tangemicioglu/Wardian/commit/a78fafb9f44a0c2a3ce07995f964baf596437bc9))
* **providers:** add runtime integration notes ([72a90df](https://github.com/tangemicioglu/Wardian/commit/72a90df6f95875d6e7cd9db194b936b61c8f6b6a))
* remove documentation audit spec file ([2b1cc8b](https://github.com/tangemicioglu/Wardian/commit/2b1cc8b86fd7475af77f3f862dbcd92d3759484c))
* rename ADRs to Specs and update architectural guidelines ([19d08c4](https://github.com/tangemicioglu/Wardian/commit/19d08c4838c13ea187b56c5ee6a2f1a0b3ed4a53))
* seed CHANGELOG.md for release-please ([a48db99](https://github.com/tangemicioglu/Wardian/commit/a48db99698f0174177a5830c1f1176837383b3cb))
* specify agent teams and bulk actions ([a39bb35](https://github.com/tangemicioglu/Wardian/commit/a39bb356fb105a3678c113626736a6116283835b))
* **specs:** add release system design (021) ([f0b7239](https://github.com/tangemicioglu/Wardian/commit/f0b7239a40dcf393c1f1ae85db4568f8daf5512a))
* **specs:** add spec 018 for source control panel ([f6319a5](https://github.com/tangemicioglu/Wardian/commit/f6319a5774c99e1d506f9a5983485e7445244d66))
* **specs:** define workflow session persistence policy ([72b42f0](https://github.com/tangemicioglu/Wardian/commit/72b42f01e49521b303d26284cd9414fdb990917f))
* Update readme build instruction ([b9fccd1](https://github.com/tangemicioglu/Wardian/commit/b9fccd18a198e30bed521f5db21078868a290678))
* **workflows:** add workflow documentation hub ([9a44116](https://github.com/tangemicioglu/Wardian/commit/9a44116c6fa6684f0d3a51a921022521b11d8114))
* **workflows:** add workflow documentation hub ([707b264](https://github.com/tangemicioglu/Wardian/commit/707b264573fae9e417644f3e756d4b95e18def98))

## [0.2.1] - 2026-03-22

### Features

- **Skill Library**: filesystem-based skill deployment system with a main library view, quick prompt injection, and skill/prompt assignment modals across agents and classes.
- **Class Management**: unified default and custom class lists sharing a single skill management UI.
- **Command Panel**: refined quick-prompt UX and added run actions for library items.
- **Navigation**: centralized sidebar collapse control in the top bar; refactored header layout and tab sizing; updated sidebar icons.
- **Branding**: simplified logo variants and restored SVG asset pipeline.
- **Auto-patch**: Gemini-CLI skills are auto-patched on deployment for consistent behavior.
- **Workflow sidebar**: redesigned with reordering, governance controls, and unit test coverage.

### Bug Fixes

- Restored session-ID retrieval on agent spawn; fixed Windows headless execution.
- Aligned session and resume IDs; fixed binary resolution in agent spawning.
- Resolved lint warnings and UI state-sync issues across agents.
- Auto-created and injected the private agent folder on spawn, ensuring include paths are correct.
- Titlebar: toggle maximize-button icon based on window state; fixed layout collapse on resize.
- Library: resolved `activeTab` jumping; decoupled prompt and skill state in the library store.

### Documentation

- Comprehensive architecture docs, ADR backfill, and user guides landed.
- Renamed ADRs to Specs; updated index and architectural guidelines.

## [0.2.0] - 2026-03-13

### Features

- **Workflow Builder**: initial mockup and then full implementation of the workflow builder, including Loop nodes with cyclic execution, UI validation, run safety, and auto-save on run.
- **Autonomous Nodes**: shell and script workflow nodes with IO separation and security validation.
- **Grid & Dashboard**: mouse-based drag-and-drop with unified selection across main views; views now filter by the active watchlist with synchronized selection.
- **Theming**: light mode, terminal theming, transparent logo, and standardized semantic theming across the app.
- **Agent Classes**: added the Generalist agent class as the default; removed the Designer class.
- **Agent Menus**: aligned menus, added workspace path, and improved watchlist interactions.

### Bug Fixes

- View switching no longer discards terminal history.
- Script error detection hardened in the workflow engine.
- Canvas centering and reset UX improved.

### Refactoring

- Codebase modularized and layout architecture reorganized.
- Terminology standardized (Warden → Coordinator/Agent).

## [0.1.2] - 2026-03-07

### Features

- Agent-panel refactor, standardized `ListEditor` UI, and path validation for agent configurations.

## [0.1.1] - 2026-03-06

### Features

- **Watchlist**: TradingView-style sidebar with mouse-based drag-and-drop, context menus, multi-list membership, and persistent storage.
- **Agent state**: improved Off-state filtering, color semantics, and explicit status text.
- **UI placeholders**: initial main-stage and sidebar view scaffolding.
- **Cross-platform data**: agent data and configurations migrated to `~/.wardian`.

### Bug Fixes

- Terminal: resolved ConPTY deadlocks, maximize bugs, and focus-filter issues; moved to event-based IO with output batching and smart scroll; gated resize/move behind window events with dimension guards.
- Terminal maximization rewritten as CSS fullscreen to preserve scrollback and the global map.
- Watchlist behavior updated to work with the new paused state (closes #36).
- Grid density reworked for 1080p to eliminate 65-column TUI wrap clipping in Gem CLI; restore vertical scroll; maximize window on launch.

### Refactoring

- Renamed Warden → Coordinator (Agent); Workflows (UI) terminology adopted.

### Documentation

- Added README, MIT license, and updated `.gitignore`.

## [0.1.0] - 2026-02-24

Initial public commit. Wardian's first release: a Tauri-based integrated agent environment with a multi-agent grid, terminal panels, and basic orchestration primitives.
