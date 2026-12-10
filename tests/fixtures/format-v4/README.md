# The format-v4 golden vault

This directory is a vault and one device's local state, as gage-rs wrote
them in format v4. It is specified by [`doc/format/v4.md`](../../../doc/format/v4.md).

**Nothing here is a secret.** The passphrase, the recovery key and the
enrollment code below are public, and they open nothing but this
fixture.

## Never edit it

The fixture was written once by the generator, `write_format_v4_fixture`
in `crates/gage-cli/src/format_v4_tests.rs`, and is never regenerated in
place. `format_v4_fixture_is_byte_stable` checks every file against
`SHA256SUMS`.

A change to the format adds a `format-v5/` fixture beside this one. This
one stays, as the proof that v4 still reads, still migrates, or is
refused as its ADR says. See
[`doc/format/README.md`](../../../doc/format/README.md).

`.gitattributes` marks this tree `-text`, so no checkout rewrites its
line endings.

## What it holds

| Path | What it is |
|---|---|
| `vault.git/` | The vault's remote, a bare repository. Tests copy it, clone the copy, and read the clone. |
| `config/config.toml.in` | `$GAGE_CONFIG/config.toml`. `@VAULT_PATH@` and `@ORIGIN@` stand for the clone's and the remote's absolute paths. |
| `data/identities/<vault-id>/` | `$GAGE_DATA`: `laptop-1`'s wrapped identity and the `vault-name.txt` marker |
| `state/<vault-id>/` | `$GAGE_STATE`: `laptop-1`'s trust cache (`known-config.toml`, `trust.toml`) |
| `recovery-key.txt` | The secret half of the `recovery-paper-key` recipient |
| `SHA256SUMS` | Every other file's hash |

The vault:

- **Name** on this device: `personal`
- **Id:** `8a0cbb50-30cc-4f92-a268-2ffcf575dae1`
- **Recipients:**
  - `laptop-1`: `age1pq1kkpqsygycxjxhzha7vwpsgvuqtj89strdanskdym23c89angtsqn0cf64lm89ym06jssjmxw7w4kdakz0zq7hfv07z4h9tzduc53esx3h66zt9njsvc6ma4lcuan5sjqjw7f5m24c3a0n348acvzw2kedrh4zj6tkqyy8feu36tyq8wnpgwhsarrnqee7s49yvp5e3nc2z49h9t993l5yfec89n8ww29qwn5ktwsx9sc3wvrw5k2680gsh9xnt9xvw08cz62q922xkl5rkvxvzskzfu5cdvtl5qpswjk84eej39eypf3dupca85pxlzksfjcx5r0yw7upjjhhjsfzjgzddrhwen5ujnwseg96pau0amqtld498kn79mufstgscdysa8p38yljx9hq30jm7tgfdus0p4v936tez4e4qq2xuk9jk5ku0ryku2ukrf508z5www9d74gyfseqp2mg4y5uyt2ysjhtxtjgqvedzvsztfjkxhpy3zpxqpyvmj4yug2rjkvgcnmykf95j22ly4vd0ym52fxdygc0ggrxddmdh0y4kxntdnteq24jq608egnhcg5sgnekfaelgpszyuldjyj7gjkzpf03300eqn9kdtmzxey4hcpr97fe340tp3de42mw2f3ljxh9k9k5d5krrqxffpn7rxg5v25pkh5n950mwa3ku3y9wtjqsqvwh4sv0u0gfzyp3s5t9retfhpyzvxclnpwr8ldv3kl2fsculs9a3jhv7v62crvnzf9zv2xvmxrlhc5fxexz0syp63gjdr6lnp4jeh8fm27xg6fpzaun6qk7gpgxzfpzyzp3nx7kr3pucuamgk3728ex8332kaekd57qn9kvyphqjyh99ejk43phqydnwg4fsv5pkpr8l66gpwt7dxj4cx7fhg9rhw0vkp2csfus2f2c4et6ehvka4svn4qunwfeawxfcrjfv64qxpktp6e8rjtkga98denq4t53qfcxr2vuzglssjmc648eg5trfdzvfsj8rmjwy3xyqx2fgv3nnuy4sjxy2fsgzvmq5raely54yddte6y3rghvv42m7y5amrqw70hrt87vv78esvq4zm7teswwcgch4t8v4uv93y3hjzmp74ykfdg5mkn9n3feszmt237rcv8m7lxneezqcqkjkzhm5fmkreygj6sv8lsj9ava2kus5qczynheytqhaevzuk9apk0qxfjmwqkrgp5ltgjelxdp9d7tu4z4a9y5pynfns7u3ynlzv9maurqv45hyn4vechfxj0y57u7z64k8edxa0rjcf2j99kupm2naefkfjt3g7qx882pht7jax2ex9l7npgyf8kzq7c5zwde2ev5kf420y0mjmsk48jpwssgcknaxv3e04dpxfk4mg70xr7uv599xv72dhwc00yh8v8p6jzcnegdmguf245t6759jhcjz52uzrun26z28hnamsg9gt6zegt93l8jq3xnv80l7eq4xpw6ec3n9u8g7842q6he96yetaul9tky2a9sntnn4ugncfzavp0ydyfvx2r6tqnpv35nuejtz9z9vrfyj4c39q2r6ed9whywamu5fgjfufwc332l5gy5lmg8cx76faq97t3tjy6frhfv49ctck6xj2kj43yn3eez63ylamxumy6wzhs9yfnqqznshxrhu5zplv5k08rjtg37vf3u3zhyrxt9ucnqr5fyjwg0y4epw84q0khr6cuyfxc5wvxg9e3xzjwjtqgvcedwhekpzh4pg260ze5rrhywxlxdv7sj50u4yj2xv45fm2f0qk5ah6sevs4f5yggq8pdg9h04q4fyuge6w35hkcslgdev8zjefl9u60uehe8dmthq9nnfc3x9ztxfauezynlhavd3q22fr3krye8d7a5uxnzmfmfkjzldgeyh0t30crxp7zyc2p5rf`
  - `recovery-paper-key`: `age1pq1k0sh0jt89d638w2qndfagz9kc3akfq5hs444v3d36kuv2udl98uj4p5gv7xmq8yshxxmqgspa255q9vm8a0rcndut32797m3qkehhgmkrvpvvdayyu5ppgyjzaccgslprs8rr2w2td0fzstqw9muyn5hr3qgd9exvagf5frxmmqhp8cnvffxtq06awywcdwp39yuffdcpju2xem5sjwpkz4a57me29lrgq2k556nk7uzz8yt9q5ufl0cxejl9vtkdd2hp6chce95z65vfhp0edcddvntyjdj2tu2rr8shnx5cg48fwaflvkxgvtvqmf3ts65qxjmv2vmuvrrnxmuau8c86042tp7vvev8affxcz6wn8fy2q55f689g9ydzv2n8vnz88qffmvjf6ms2jvj532gk9rdsx6gl2cj2r26lpk8u573262av0eyreks6j2s9s9a3znz2459srm5ydrv8gxhxlved9mzr4t826897fvj5gclwmhyq7fcezrcx3r90dxyxprqapz926qdwuxj223ftyerjmgqe7a70r2kyyymxckrxfqxva2smxsw47p77f5zd2kz6802t54vdsfxwj4t69mc3u4qy6vtqpyvpnt49zmdmg4aceq44unjzem4243jzpmhvfjt4lme3rps6d3kwmqyaww9rqp979z0ncxwrm0ueesp3rspycqw27zr33qy7kztdygt5g89p2fthwcgeyge82xt3gm65c32qft6ccyvjm5jggvx5j4wfpuwt3ydku8g86w5208c2jrkj6v0usy5a8kww67xav0l0yvc9daxwrmgtuhrxq89dpyhxxpuy4v656fn0et2e4jqgq9hs6wvqg8p329mszxs8d60pz6azgsjwf8sefjvn39deeu5ppx6jlkuxvj4r5zc3cmxkv3dn49exx9wy4kmugez62zh2mzg5j2hyun3e305q2gq2qn8m432cu789jz659sy0jpl438q2uzzpmc6atnkad8h3ushck8rkv5c27t0xh5f4j5zxdv6u26flrrtrf6c3m4krqrd95uveljp76hzrnug7v46cupd6aqrh5vp0xrpgpfdvumlkycwqtrrnh4jerqyvsfcj3r3jj2x7splvy6havj5l4aw25a0wn2rq56cm63xzwvjwqluqd93uu0pk9rrhjq8ls73zfxgspzw5f0dn2ge2xrytrdkx2dukwx5qvfgu33pd72yxh9p9dgu9r03hy8p7zzq0gm382pjhw7pgea5utktpz6xf4q8x28dpj2653sp2yfuhk94m43k3hk9wuypjhg46af3p4s7ffytu0sspdxj99jcz9z227fruepxav5vs62fs3eh9q6nuejlwzmh89x4wnxmvqyyqzh5wu6gnxhpnpcytv5sua27gdp00kzeqwh86wxxqad9q7p242whhkqls3nz4cyny3qwk27dm9aehgmwyd9r76thvfshwf3kk2kgwdgc2znjtdmpnn4kqxursvjjmvjwt4zz65ewqnw8ykdvkj7e4rm8gyx3cwscav8zwchsaf66c6ej3p4w8knfp0gvcgawq3ucee4qn85hx4rjwhh6ssftlrwwv5q7p9hc23zxrltw34gm4yxhsc380aj8vghwfq3lspcm5p6pfjyxyecruzfvggdrpztlusmcyuqxfn3g9twtv245lpu49tgytqe6jl5458tzy0pvkfng6wgw4gvy7xrsd5aw54lgxrg4t9katurpqdxc5kejpcq323ht090aad9y6atcsg5zqv5xj69ccrnvv6fyt4fq725qjvhvyvfapdw27gcvhrrxk9zes2vu23qrfeu94jxm8g8akdn8rys4a60m2am6pas298dlstz2um3fjvxqg7us45d5kva662d8xvsu427dr5w2gv772jqsmczrqrwqqamm7sedgxftlnd`
- **MAC key:** `.gage/vault-key.age`, sealed to both recipients. Every
  entry's payload ends in an `auth` line under it.
- **Entries:**
  - `github`: a description, two `fields`, and two keys this build
    doesn't know (`x-future-plain`, `x-future-map`)
  - `recovery notes`: a multi-line value
  - `wifi`: a title and a value only
- **Pending:** an enrollment request from `phone-1`
  - id `36bc14f5-7160-4936-8e4c-4838f0acb6bc`
  - code `GAGE-AT0M-70GT-9AGW-PTC4`
  - Its expiry passed long ago, so tests read it at a fixed clock.
- **History:**
  - `init`
  - two entry writes
  - the enrollment request
  - an entry written while the remote was unreachable
  - the `gage: merge origin` commit that joined them

`laptop-1`'s identity file:

- **Passphrase:** `format-v4 fixture passphrase`
- **Wrapped at:** scrypt work factor 10, not the shipped 19. Readers cap
  the factor at 22 and set no floor, so this is the real unwrap path,
  only cheaper.

`[shell]` sets every key, both durations included.
