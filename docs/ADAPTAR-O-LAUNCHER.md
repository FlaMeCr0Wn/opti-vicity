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

- **Fundo**: a arte de pôr do sol em tela cheia, respirando devagar (Ken Burns, 38 s) com um brilho
  pulsando no horizonte. Vem de `background.png/.jpg/.webp` ao lado do `.exe` (ou em
  `%LOCALAPPDATA%\opti-vicity`); sem arquivo, um gradiente de entardecer. Limite ~1,4 MB.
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
  numa janela de 800×450) e **o progresso é o contorno da pílula sendo desenhado** do meio do topo, no
  sentido horário, em rosa → laranja com brilho (`pillPath()` mede a pílula ao fração de pixel; sem
  total, um traço de luz corre em volta). Fase à esquerda, % à direita.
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
   launcher, feche e copie `%LOCALAPPDATA%\opti-vicity\cache\pipelines\known-pipelines.bin` e
   `known-shaders.bin` para `seed\`. **Não vai para o repositório** (contém shaders do jogo).
   Sem semente, a primeira sessão anota o livro e a preparação completa acontece no início seguinte.
3. **Arquivos do jogo na RAM.** Enquanto não houver um plano deste PC, a sessão grava o log de
   streaming do motor (`VICTORY_DSTORAGE_LOG`, ~0,3 GB/h, apagado depois). Ao fechar, as leituras
   dos primeiros 4 min viram um plano (`%LOCALAPPDATA%\opti-vicity\preload-<tamanho do exe>.tsv`,
   até 3 GB, trechos juntados). Antes de cada partida o plano é lido uma vez (até 60 s), e o Windows
   fica com esses trechos no cache de arquivos: o carregamento e a primeira área não esperam o disco.
   A quantidade segue a RAM livre (`ram::wanted()` reservado para o jogo; 256 MB a 3 GB). A release
   também pode trazer `seed\preload.tsv`.

Os três aparecem na página: etapas na pílula e "Arquivos pré-carregados na memória" na aba Shaders.
Testes: `cargo test --release -p opti-vicity` (inclui os de `preload.rs`).

## 4. Apontar para outra build do motor

O launcher procura `victory.exe` em `bin\` ao lado dele (ou ao lado dele mesmo), em
`settings::engine()`. Para usar outra build, troque o arquivo ou mude essa função. Quando o
`victory.exe` muda, o carimbo (`engine_stamp`: tamanho + data + `PREPARED_FOR`) muda e a preparação
roda de novo, incluindo a primeira vez completa. Se você mudar algo que altera as traduções sem
trocar o exe, suba a constante `PREPARED_FOR`.

## 5. Perfil para outra placa (`settings::environment`)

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

## 6. Montar o pacote para alguém

```
opti-vicity\
  opti-vicity.exe          (target\release\opti-vicity.exe)
  bin\victory.exe          (a build do motor)
  background.png           (opcional: a arte de fundo, ≤ 1,4 MB)
  title.png                (opcional: a arte do título, ≤ 400 KB)
  seed\known-pipelines.bin (opcional, recomendado: o livro-semente)
  seed\known-shaders.bin
  seed\preload.tsv         (opcional: plano de pré-carga)
```

Compilar: `cargo build --release --locked -p victory -p opti-vicity` (Rust 1.98.1 + VS 2022 C++ com
Windows SDK). Antes de entregar: `cargo test --release -p opti-vicity` e
`cargo clippy --release -p opti-vicity`.

## 7. Checklist ao terminar uma mudança

- [ ] Testes e clippy passam.
- [ ] A página funciona no modo demo (todas as telas: início, primeira vez, preparando, configurações, controles, diálogos).
- [ ] Testei no launcher de verdade (WebView2), em PT e EN.
- [ ] Nada do jogo entrou no repositório.
- [ ] README atualizado se mudou algo que o usuário vê.
