# Como adaptar o launcher (guia para IAs e pessoas)

Este guia é para quem (pessoa ou IA, como o Claude Code) vai mexer no launcher do opti vicity
(`apps/opti-vicity`): trocar o visual, ajustar o preload, apontar para outra build do motor ou criar
um perfil para outra placa de vídeo. Leia antes de mudar qualquer coisa.

> Regra nº 1 do projeto continua valendo ([asset-policy.md](asset-policy.md)): **nada do jogo nem
> material proprietário vai para o repositório**. Arte do GTA VI, saves, shaders traduzidos e a lista
> de pipelines são distribuídos **fora** do repositório (no zip da release, ao lado do `.exe`).

## 1. Mapa do launcher

| Arquivo | O que faz |
|---|---|
| `src/main.rs` | Abre a página (WebView2) ou a janela simples quando o WebView2 falta. |
| `ui/index.html` | **A página inteira**: visual, animações, textos PT/EN e a lógica da tela (JS). Vai embutida no `.exe` (`include_str!`). |
| `src/web.rs` | Ponte Rust ⇄ página: monta o HTML (`{{BG}}`, `{{TITLE}}`), manda o estado (`send_state`), recebe os cliques (`on_page`). |
| `src/work.rs` | O trabalho fora da janela: preparar (traduzir shaders, `warm`), pré-carregar arquivos, rodar o jogo, ler o log de crash. |
| `src/preload.rs` | **Primeira vez obrigatória, livro-semente e pré-carga de arquivos na RAM** (veja a seção 3). |
| `src/settings.rs` | `launcher.ini`, pastas, e **`environment()`: as variáveis `VICTORY_*` com que o motor roda** (o "perfil"). |
| `src/ram.rs`, `saves.rs`, `crash.rs`, `diag.rs` | Cartão de RAM, saves próprios, explicação de crash, modo diagnóstico. |

Fluxo de um clique em **Jogar**: página → `on_page("play")` → `go()` → `work::start()` →
(primeira vez? semente + preparação completa) → `prepare()` → `preload::warm_files()` → `run()` →
o jogo fecha → `preload::learn()` → a página volta.

## 2. O visual (padrão do launcher)

O padrão vem dos frames de design do launcher original. **Mantenha-o** em qualquer tela nova:

- **Fundo**: um **vídeo em loop** (`background-video.mp4`/`.webm` ao lado do `.exe` ou em
  `%LOCALAPPDATA%\opti-vicity`), mudo, cobrindo a janela; ele é servido pelo próprio WebView2 a partir
  da pasta dele (`SetVirtualHostNameToFolderMapping`, host `opti.assets`, em `web.rs`), porque não cabe
  na página. **Pausa enquanto o jogo roda ou a janela está escondida** (não gasta GPU durante o jogo).
  Sem arquivo local, o vídeo vem do release `arte` do GitHub do projeto (`VIDEO_URL` em `web.rs`;
  não é empacotado). Sem conexão, a imagem `background.png/.jpg/.webp` (≤ 1,4 MB) respirando devagar; sem nenhuma, um
  degradê de entardecer. A página inteira (`NavigateToString`) tem limite de 2 MB: imagem de fundo e
  título entram como data URI, por isso o título deve ter ≤ 400 KB e, com vídeo, a imagem de fundo
  nem entra. Vídeo testado: H.264 4K, 36 s, sem áudio, `moov` no início (`-movflags +faststart`).
  **O fundo fica parado** (só o vídeo tocando): nada mexe nele quadro a quadro. Seguir o mouse,
  partículas, brilho com mesclagem e desfoque por cima de um vídeo 4K deixavam a janela travando.
- **Topo**: marca `V/` + "OPTI VICITY" à esquerda; ícones redondos e transparentes à direita
  (controles, save, logs, **engrenagem** = configurações). Bolinha amarela pulsando = algo pede atenção.
- **Janela sem barra de título, cantos arredondados, tamanho fixo** (`web.rs`: `WM_NCCALCSIZE`,
  `DWMWA_WINDOW_CORNER_PREFERENCE`, estilo `FIXED` sem moldura de redimensionar nem maximizar): depois
  da engrenagem, um traço fino e minimizar / fechar no mesmo estilo (o fechar esquenta para o rosa do
  logo). O fundo vazio arrasta a janela (`win|drag`). **Cuidado com nomes de classe curtos**: `.x`,
  `.sw` etc. já existem; duas colisões assim já quebraram o seletor S/X e as bordas.
- **Canto inferior direito**: HUD do PC sem caixa (placa, CPU, RAM) com um anel fino do uso de RAM
  ("38% RAM"); com pouca RAM fica âmbar e o que fechar vai só no tooltip.
- **Centro**: a arte do título (`title.png/.webp/.jpg` ao lado do `.exe`, até 400 KB), entrando com
  um "rise" e flutuando; sem arquivo, o logo SVG do opti vicity.
- **Embaixo**: **uma pílula branca "Jogar"** (Poppins 600, texto escuro). Ao preparar, **o próprio
  botão se transforma na pílula de carregamento** (as proporções do launcher antigo: 116×34 → 300×24
  numa janela de 800×450). **O progresso é uma onda, como as barras do Windows**: uma faixa suave de
  cor atravessa a pílula branca da esquerda para a direita, sem parar, e atrás dela a pílula volta a
  ficar branca. A cor da faixa é a do ponto onde ela está no **degradê do logo do GTA VI**: laranja ao
  entrar (esquerda), depois coral, rosa, roxo e **azul ao sair** (direita). É um degradê fixo na
  pílula visto por uma máscara suave que se move (`.prog .wave`, `@keyframes wave`): só a máscara
  anda, e o custo é baixo. **Dentro da pílula, só a porcentagem**, em preto. A fase, a etapa, a
  contagem e o tempo restante ficam na linha de baixo. Já foram rejeitados: barra que enche, contorno
  que se desenha, brilho/glow e animação em blocos.
- Uma linha de texto discreta sob a pílula (estado, aviso de primeira vez). Na primeira vez, quatro
  barrinhas mostram a etapa (traduzir → compilar → carregar arquivos → abrir).
- **Configurações**: cartão escuro (`--card #2a2833`), cantos 26 px, marca à esquerda, título
  centralizado, X à direita; abas à esquerda; linhas com rótulo e controle; toggles com gradiente;
  o fundo desfoca atrás. Diálogos usam o mesmo cartão, menor.
- Animações: curvas `--ease` e `--spring` (topo do CSS); respeite `prefers-reduced-motion`.
- Fontes: Poppins (Google Fonts, com fallback Segoe UI). Cores todas em `:root`.

Para ver a página sem compilar: sirva a pasta `ui` (por exemplo `python -m http.server`) e abra no
navegador. Fora do launcher ela entra num **modo demo** com um PC inventado. Atalhos na URL:
`#first` (primeira vez), `#first-run` (roda a primeira vez acelerada), `#settings`, `#settings-sh`
(aba Shaders), `#controls`. Para ver o fundo e o título, troque `{{BG}}`/`{{TITLE}}` numa cópia.

Toda mensagem nova do Rust para a página passa por `send()` em `web.rs`; o JS trata em `onMessage()`.
Campos novos de estado entram em `send_state()` (Rust) e em `render()` (JS), e também no `demo()`.

- **Ícone do app** (barra de tarefas, Explorer, atalhos): `apps/opti-vicity/assets/icon.ico`, a marca
  "V/" do opti vicity em branco sobre transparente, em 16–256 px. O `build.rs` usa esse arquivo quando
  ele existe; sem ele, desenha o emblema antigo. Para trocar, gere outro `.ico` com esses tamanhos
  (ex.: Pillow, `img.save('icon.ico', sizes=[(16,16),(24,24),(32,32),(48,48),(64,64),(128,128),(256,256)])`).
  O Explorer guarda ícones em cache: um exe recompilado no mesmo lugar pode mostrar o ícone velho até
  o cache se atualizar.

## 3. O preload (o que faz o jogo não travar)

Tudo em `src/preload.rs`, chamado de `work.rs`:

1. **Primeira vez obrigatória e completa.** Enquanto `cache\opti-first-run.txt` não tiver o carimbo
   desta build do motor, Jogar (ou Preparar) traduz os shaders e compila **todos** os pipelines que o
   livro conhece (`victory warm` sem `--used`), sem perguntar. É o que tira as travadas de 0,5–2 s na
   primeira visita a cada área. Uma build nova do `victory.exe` refaz a primeira vez.
2. **Livro-semente.** Na primeira vez num PC ainda não existe o livro (`known-pipelines.bin` +
   `known-shaders.bin`, gravados pelas sessões de jogo), então não haveria o que compilar. A release
   pode trazer o livro das sessões do desenvolvedor em **`seed\`** ao lado do `.exe`; ele é copiado
   para o cache quando o cache não tem. Para gerar: jogue bastante (cidade, carro, missões) com o
   launcher, feche e aperte **Configurações → Shaders → Gerar semente** (`preload::export_seed`:
   copia `known-pipelines.bin`, `known-shaders.bin` e o plano de pré-carga para `seed\` ao lado do
   `.exe`). **Não vai para o repositório** (contém shaders do jogo): vai no zip da release.
   Sem semente, a primeira sessão anota o livro e a preparação completa acontece no início seguinte.
3. **Arquivos do jogo na RAM (contra as travadas andando e dirigindo).** Toda sessão grava o log de
   streaming do motor (`VICTORY_DSTORAGE_LOG`, ~0,3 GB/h, apagado depois). Ao fechar, **tudo** o que o
   jogo leu (o carregamento e depois o mundo chegando enquanto se anda e dirige) é somado ao plano das
   sessões anteriores (`%LOCALAPPDATA%\opti-vicity\preload-<tamanho do exe>.tsv`, até 8 GB, trechos
   juntados), **na ordem em que o jogo precisou**. Antes de cada partida o plano é lido nessa ordem
   (até 90 s): primeiro os arquivos do próprio cache que o jogo lê logo no início
   (`pipeline-pack.bin`, `host-pipelines.bin`, o livro; `preload::cache_files`), depois os trechos do
   jogo, até onde a RAM livre deixa (`ram::wanted()` fica reservado para o jogo; 256 MB a 8 GB). O
   Windows mantém isso no cache de arquivos, e o streaming do mundo sai da memória em vez do disco.
   Quanto mais se joga, mais do mapa fica coberto. A release também pode trazer `seed\preload.tsv`.
   *Limite honesto*: isto tira as esperas de disco; travadas de CPU/GPU do motor (muitos desenhos de
   uma vez) não mudam com pré-carga.
4. **Shaders novos antes de cada partida.** Cada sessão anota no livro os pipelines que o jogo criou
   (áreas novas, missões). Se o livro cresceu desde a última preparação (`opti-book-prepared.txt`:
   tamanhos dos dois arquivos), o Jogar roda `warm` completo antes de abrir; ele pula o que já fez
   (`warm-done.txt`), então só os novos são compilados ("Preparando os shaders novos"). Sem isso eles
   só seriam compilados se a pessoa apertasse Preparar, e travariam na primeira visita.

A preparação roda com **prioridade abaixo do normal** (`BELOW_NORMAL_PRIORITY_CLASS` em `work::step`;
os processos de cada pipeline herdam): usa a CPU que sobra, mas a página e o vídeo de fundo seguem
fluidos. A página agrupa as mensagens de progresso (no máximo ~10 por segundo) e só refaz o contorno
da pílula quando o tamanho dela muda.

Todos aparecem na página: etapas na pílula e "Arquivos pré-carregados na memória" na aba Shaders.
Testes: `cargo test --release -p opti-vicity` (inclui os de `preload.rs`).

## 4. Fazer funcionar no PC de quem recebeu (passo a passo para a IA)

Siga na ordem; pare e conserte no primeiro passo que falhar.

1. **Pré-requisitos**: Windows 11, Rust 1.98.1 (`rust-toolchain.toml`), Visual Studio 2022 Build
   Tools com C++ e Windows SDK (o `rc.exe` embute ícone e manifesto), e o **WebView2 Runtime** (vem
   no Windows 11; sem ele o launcher abre a janela simples antiga, `main.rs`).
2. **Aplicar as mudanças** (se vieram como patches) no repositório, a partir do commit `6245fcd`:
   `git am 000*.patch`. Se a base for outra, `git am -3` e resolva os conflitos mantendo as duas
   coisas (as mudanças daqui ficam quase todas em `apps/opti-vicity`).
3. **Compilar**: `cargo build --release --locked -p victory -p opti-vicity`, depois
   `cargo test --release -p opti-vicity` e `cargo clippy --release -p opti-vicity`.
4. **Montar a pasta** (seção 7): `opti-vicity.exe` em cima, `victory.exe` em `bin\`, e ao lado, se a
   pessoa tiver, `background.png` e `title.png` (arte, fora do repositório).
5. **Primeira abertura**: abrir o `.exe`, escolher a pasta do jogo (a que tem
   `game_scarlett_master.exe` e `shaders.rpf`) e apertar **Jogar**. Esperado, na pílula:
   "Etapa 1 de 4 · Traduzindo os shaders do jogo" (~25 mil, minutos), depois "Preparando todos os
   shaders" (só se já houver livro ou semente; 20–60 min), "Carregando os arquivos do jogo na
   memória" e o jogo abre. Sem livro nem semente, a etapa 2 é pulada e acontece no início seguinte.
6. **Placa NVIDIA**: no Painel de Controle da NVIDIA, *Gerenciar as configurações em 3D → Tamanho do
   cache do sombreador → 100 GB ou Ilimitado*. Com o limite padrão o driver apaga o que foi preparado
   e as travadas voltam (o launcher avisa na aba Shaders).
7. **Gerar a semente** depois de uma sessão longa (Configurações → Shaders → Gerar semente) e mandá-la
   na pasta `seed\` junto com a release.
8. **Conferir**: na aba Shaders, "N de N prontos"; no jogo, F10 mostra o painel. Áreas novas não devem
   travar mais de uma vez; se travarem sempre, o cache do driver está sendo apagado (passo 6).

Onde olhar quando algo dá errado (`%LOCALAPPDATA%\opti-vicity\logs`):

| Sintoma | Onde | O que costuma ser |
|---|---|---|
| "victory.exe não encontrado" | página | `bin\victory.exe` ausente ao lado do launcher. |
| A preparação falha | `prepare.log` | Um programa travou o driver: o launcher o põe em `cache\leave-out.txt` e segue no próximo início. |
| O jogo fecha com erro | `game.log` (e o aviso do launcher, `crash.rs`) | Memória (feche programas), Smart App Control bloqueando, ou um pipeline do driver. |
| O pré-carregamento não fez nada | `preload.log` | Ainda sem plano (a primeira sessão aprende), ou pouca RAM livre (o orçamento cai para 256 MB). |
| Janela branca / sem página | — | WebView2 ausente ou antigo: instale o WebView2 Runtime (Evergreen). |
| SmartScreen avisa | — | O exe não é assinado: "Mais informações" → "Executar assim mesmo". |

## 5. Apontar para outra build do motor

O launcher procura `victory.exe` em `bin\` ao lado dele (ou ao lado dele mesmo), em
`settings::engine()`. Para usar outra build, troque o arquivo ou mude essa função. Quando o
`victory.exe` muda, o carimbo (`engine_stamp`: tamanho + data + `PREPARED_FOR`) muda e a preparação
roda de novo, incluindo a primeira vez completa. Se você mudar algo que altera as traduções sem
trocar o exe, suba a constante `PREPARED_FOR`.

## 6. Perfil para outra placa (`settings::environment`)

As variáveis `VICTORY_*` que o motor recebe estão em `environment()`. O launcher **apaga** qualquer
`VICTORY_*` herdado do sistema (menos `VICTORY_DATA_DIR`), então o perfil é só o que está ali.
Para outra placa, detecte-a (o launcher já lê GPU, VRAM e RAM para o cartão "Seu PC") e acrescente ou
troque chaves. Notas medidas numa **RX 5500 XT (RDNA1, 8 GB)** com outro fork do motor, úteis como
ponto de partida para placas fracas, **confirme no seu motor antes**:

- `VICTORY_BARRIER_FILTER=0`: com o filtro ligado, uma barreira entre a limpeza e o preenchimento do
  histograma de luminância sumia, a exposição automática travava no máximo e o mundo aberto ficava
  todo branco.
- Placas sem mesh shaders (RDNA1, GTX 10xx): o motor emula as malhas em lotes com uma área por lote;
  dirigindo, um lote pediu até 58 MB e o que não cabia em 32 MB sumia por um quadro (asfalto e
  objetos piscando). Garanta folga nessa área.
- `VICTORY_RENDER_SCALE` de 0,5 → 1,0 custou ~20% de FPS; texturas completas em vez de `MIP_DROP=2`, ~9%.
- `VICTORY_TITLE_HIGHEST=-1` (fork do RX 580) **piorou** numa CPU de 6 núcleos (i5-12400F): 12 → 7 FPS.
  Meça antes de ligar.
- Com 24 GB de RAM o jogo fica no limite (16–17 GB privados): o cartão de RAM e o preload já
  levam isso em conta.

Regra para qualquer ajuste de perfil: **mude uma coisa por vez e meça** no mesmo save e no mesmo
trajeto (o modo diagnóstico grava cada quadro longo), sempre com o PC livre.

## 7. Montar o pacote para alguém

```
opti-vicity\
  opti-vicity.exe          (target\release\opti-vicity.exe)
  bin\victory.exe          (a build do motor)
  background-video.mp4     (opcional: o fundo em vídeo, em loop; H.264; sem ele, o do release `arte`)
  background.png           (opcional: a arte de fundo sem vídeo, ≤ 1,4 MB)
  title.png                (opcional: a arte do título, ≤ 400 KB)
  seed\known-pipelines.bin (opcional, recomendado: o livro-semente)
  seed\known-shaders.bin
  seed\preload.tsv         (opcional: plano de pré-carga; o botão Gerar semente já copia os três)
```

Compilar: `cargo build --release --locked -p victory -p opti-vicity` (Rust 1.98.1 + VS 2022 C++ com
Windows SDK). Antes de entregar: `cargo test --release -p opti-vicity` e
`cargo clippy --release -p opti-vicity`.

## 8. Checklist ao terminar uma mudança

- [ ] Testes e clippy passam.
- [ ] A página funciona no modo demo (todas as telas: início, primeira vez, preparando, configurações, controles, diálogos).
- [ ] Testei no launcher de verdade (WebView2), em PT e EN.
- [ ] Nada do jogo entrou no repositório.
- [ ] README atualizado se mudou algo que o usuário vê.
