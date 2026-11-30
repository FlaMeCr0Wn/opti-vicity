# Plano: um backend Vulkan para o motor

Estado: proposta, 2026-11-30. Nada disto está feito. O backend D3D12 atual continua sendo o padrão até
o Vulkan provar, medido no mesmo save e trajeto, que é melhor em NVIDIA **e** AMD.

## 1. Objetivo

Trocar a forma como o `victory.exe` entrega o trabalho da GPU ao PC: em vez de Direct3D 12, Vulkan,
com um modelo de memória e de shaders mais próximo do que o console faz. O carregador, as funções do
sistema (HLE) e a análise dos shaders do console continuam; o que se reescreve é a ponta da GPU.

Não é trocar de linguagem: Rust gera código tão rápido quanto C/C++ (o mesmo LLVM, sem coletor de
lixo). Os custos medidos são de arquitetura, não de linguagem.

## 2. Por que: o que medimos e de onde vem

| Problema medido | Onde vem do D3D12 | O que o Vulkan oferece |
|---|---|---|
| Travadas compilando pipelines: ~84 mil combinações conhecidas, 1.000–2.000 recompiladas por sessão antes do `places`, esperas de 1–2 s por quadro | O D3D12 exige um objeto de pipeline monolítico (shaders + todo o estado) compilado pelo driver para cada combinação. A GPU do console não tem isso: o estado são registradores mudados na hora | `VK_EXT_shader_object`: cada shader compilado uma vez, estado dinâmico. `VK_EXT_graphics_pipeline_library`: pedaços compilados separados e juntados na hora (plano B) |
| Memória: commit livre ≤ 4 GB em 79 % do tempo, 0,3 GB no pior momento; espelhos de buffers ~1,5 GB; 1,78 milhão de faltas de página no quadro de entrada; 2,4 GB de cópias | No console CPU e GPU leem a mesma memória. O D3D12 não deixa a GPU ler memória comum do processo: o motor mantém cópias e vigia as escritas do jogo (páginas protegidas) | `VK_EXT_external_memory_host`: a memória que o jogo escreve é importada como memória da GPU, sem cópia e sem vigiar |
| Tradução dos shaders presa a descritores: os shaders do console leem por endereço (64 bits); aqui cada endereço é rastreado até um parâmetro da raiz (`resource.rs`, root SRVs com viés) | DXIL não tem ponteiros | `buffer device address`: o shader traduzido lê pelo endereço, como o console |
| Descritores: o jogo escreve descritores na própria memória (32 bytes cada); aqui são copiados para heaps do host | Heaps de descritores são objetos opacos | `VK_EXT_descriptor_buffer`: descritores também são memória comum (o formato ainda é traduzido, mas a cópia fica simples) |

## 3. O que este PC tem (RTX 3080 Ti, driver 621.14, Vulkan 1.4)

Lido com `vulkaninfo` em 2026-11-30. Tudo o que o plano usa está lá:

- `VK_EXT_shader_object`, `VK_EXT_graphics_pipeline_library`, `VK_EXT_extended_dynamic_state3`,
  `VK_EXT_vertex_input_dynamic_state`, `VK_KHR_dynamic_rendering`
- `VK_EXT_external_memory_host` (alinhamento de importação 4 KiB: página a página),
  `VK_KHR_buffer_device_address`, `VK_EXT_descriptor_buffer`, `VK_EXT_mutable_descriptor_type`
- `VK_EXT_mesh_shader`, `VK_KHR_ray_query`, `VK_EXT_subgroup_size_control` (ondas de 32 apenas),
  `VK_EXT_custom_border_color`, `VK_EXT_memory_budget`, `VK_EXT_memory_priority`,
  `VK_EXT_pageable_device_local_memory`, `VK_KHR_present_wait`, `VK_NV_low_latency2` (Reflex),
  `VK_EXT_device_fault` e checkpoints (para diagnosticar travamentos da GPU)

Não tem: `VK_EXT_map_memory_placed` (mapear memória da GPU num endereço escolhido). Então a VRAM
não pode ficar nos endereços do jogo; a memória do jogo continua na RAM e é importada.

A memória do PC hoje: 11,8 GiB de VRAM, e só 214 MiB de VRAM visível pela CPU (Resizable BAR
desligado). Com ReBAR ligado esse pedaço vira a VRAM toda, e a CPU poderia escrever direto nela.

**A verificar antes de decidir: AMD.** Precisamos do `vulkaninfo` de pelo menos uma placa AMD
recente (RDNA2/RDNA3) no Windows, para as mesmas extensões. Sem `shader_object` lá, o plano B é
`graphics_pipeline_library`.

## 4. Arquitetura proposta

```
 victory-loader ─► código do jogo ─► victory-hle (D3D12.X do console)
                                          │
                        ┌─────────────────┴─────────────────┐
                        ▼                                   ▼
                 victory-gpu (D3D12, atual)          victory-vk (novo)
                        │                                   │
                        ▼                                   ▼
          victory-shader: IR, estrutura, recursos (compartilhado)
                 │                                  │
           emissor DXIL (atual)              emissor SPIR-V (novo)
```

Uma chave escolhe o backend (`VICTORY_BACKEND=vulkan`); o D3D12 segue funcionando o tempo todo.

### 4.1 Memória: três tipos

1. **O que a CPU do jogo escreve e a GPU lê** (constantes, vértices dinâmicos, dados por quadro):
   importado da RAM (`external_memory_host`) e lido pelo endereço. Sem espelho, sem página
   vigiada. Custo: a GPU lê pela PCIe; serve para dados pequenos ou lidos poucas vezes.
2. **O que a GPU usa pesado** (render targets, profundidade, texturas): na VRAM, como hoje. O que
   muda é o caminho de subida: cópia a partir da memória importada, sem passar por espelhos. Com
   ReBAR, escrita direta.
3. **O que a CPU lê de volta**: memória de leitura do host, como hoje.

A decisão de qual tipo cada alocação é usa o que já sabemos dela (o que o jogo pede ao XMem/D3D12.X
e o que o motor já mede hoje: `knownwrites`, `titlewrite`, os medidores de cópia).

**Variante com Resizable BAR (ver seção 7.1):** quem entrega memória ao jogo é a nossa camada (XMem).
Em vez de dar ao jogo memória comum e copiá-la para a placa, ela pode dar um endereço que já é VRAM
visível pela CPU: o jogo escreve direto na placa e a GPU lê na velocidade da VRAM, sem espelho. É o
efeito do Valhalla-xmem, feito do lado de cá do driver. Pede ReBAR ligado (hoje este PC enxerga só
214 MiB da VRAM pela CPU) e que o jogo não dependa de endereços fixos para essa memória (a verificar:
os logs mostram a memória da GPU do jogo numa faixa própria, perto de `0x9_0000_0000`). Leituras da
CPU nessa memória são lentas (sem cache): o que o jogo lê de volta precisa de outro caminho.

### 4.2 Shaders

- Um emissor SPIR-V novo sobre a mesma IR que o emissor DXIL usa (`ir`, `structure`, `resource`
  continuam). O emissor DXIL atual escreve bitcode LLVM à mão; o SPIR-V é mais simples (SSA direto,
  sem LLVM).
- Leituras por endereço viram ponteiros (`buffer device address`), não root SRVs.
- Ondas: a NVIDIA só tem ondas de 32; o console usa 64 em parte dos shaders. A forma "pareada" que
  o emissor DXIL já tem (dois lanes do console por thread) é reaproveitada.
- Validação: `spirv-val` e os testes de diferença que já existem para DXIL (`diff_tests`).

### 4.3 Pipelines

- `shader_object`: cada shader traduzido vira um objeto compilado uma vez; o estado (mistura,
  profundidade, rasterização, formato dos vértices) é dinâmico. A explosão de combinações some.
- O driver ainda compila cada shader uma vez para a placa; isso vai para a preparação do launcher,
  que já traduz todos os shaders conhecidos.
- `places`, o pacote de pipelines e a biblioteca deixam de ser necessários nesse backend.

### 4.4 Tela, upscalers e menu

- Swapchain Vulkan; Reflex por `VK_NV_low_latency2`.
- DLSS e DLSS FG: o Streamline tem caminho Vulkan. FSR 3.1: tem versão Vulkan.
- O overlay e o menu F1 precisam ser portados.

## 5. O que se aproveita e o que se reescreve

| Parte | Tamanho hoje | No Vulkan |
|---|---|---|
| `victory-loader`, `victory-pe`, `victory-core`, `victory-formats` | ~14 mil linhas | ficam iguais |
| `victory-hle` | ~29 mil linhas | fica; só a ligação D3D12.X → backend muda |
| `victory-shader` | ~54 mil linhas | IR, estrutura e recursos ficam; emissor SPIR-V novo |
| `victory-gpu` | ~129 mil linhas | é quase todo D3D12: `victory-vk` é reescrito, usando o conhecimento (formatos, correções do `bug-journal.md` e `findings.md`, medidores) |

O tamanho do `victory-gpu` é a medida honesta do trabalho: são meses, não semanas.

## 6. Etapas, cada uma com decisão no fim

**Fase 0: protótipo isolado (fora do jogo).** Prova as três apostas antes de qualquer compromisso:
1. `vulkaninfo` numa AMD (extensões da seção 3).
2. Importar memória comum (`external_memory_host`), ler por endereço num compute shader, medir a
   banda pela PCIe contra a VRAM.
3. Traduzir um shader real do cache para SPIR-V (só o caminho mínimo do emissor), criar como
   `shader_object`, medir o tempo de criação contra o pipeline DXIL do mesmo shader.

Decisão: as três passam nas duas marcas? Segue. Alguma falha? O plano é revisto (por exemplo,
`graphics_pipeline_library` no lugar de `shader_object`).

**Fase 1: emissor SPIR-V completo.** Todos os shaders do cache traduzem e validam; testes de
diferença contra o DXIL. O jogo ainda roda em D3D12.

**Fase 2: backend mínimo.** `VICTORY_BACKEND=vulkan` leva o jogo até o menu. Memória ainda no modelo
antigo (espelhos), para mudar uma coisa por vez.

**Fase 3: modelo de memória novo** (seção 4.1), medido contra a fase 2: commit livre, faltas de
página, quadro de entrada. A variante com ReBAR não depende do Vulkan: pode ser testada antes, no
backend D3D12 (heaps de upload na GPU), se o usuário ligar o ReBAR.

**Fase 4: jogo inteiro e paridade visual.** Mesmo save e trajeto, comparado com o D3D12 e com
gravações do console.

**Fase 5: upscalers, geração de quadros, overlay, menu F1, launcher.**

**Fase 6: padrão.** Só quando for melhor medido em NVIDIA e AMD; o D3D12 continua como alternativa.

## 7. Riscos

- **Driver AMD**: suporte e qualidade das extensões no Windows (a fase 0 responde).
- **Tradução nova, bugs visuais novos**: muitas correções de hoje estão no emissor DXIL; cada uma
  precisa do seu equivalente. O `bug-journal.md` e os testes atuais são o mapa.
- **PCIe**: memória importada lida pela GPU é mais lenta que VRAM; escolher mal o tipo de cada
  alocação troca travada por quadro lento. Medir na fase 0 e na fase 3.
- **Ray tracing** (`fork-ray-tracing.md`): fica para depois da fase 4.
- **Tempo**: meses de trabalho em paralelo à manutenção do backend D3D12.

### 7.1 O que o Valhalla-xmem mostra (lido em 2026-11-30)

[Skrills68/Valhalla-xmem](https://github.com/Skrills68/Valhalla-xmem), sobre
[lobomfz/VIctory-xmem](https://github.com/lobomfz/VIctory-xmem) (GPL-3.0-or-later). Lido, não
compilado nem rodado.

- **O que faz:** no Linux com placa AMD e ReBAR, o motor continua em D3D12 sobre o vkd3d-proton; um
  patch de ~1.500 linhas no driver Mesa (RADV) põe a VRAM nos mesmos endereços de CPU que o jogo usa
  (exporta a memória da placa e a mapeia por cima dos endereços do jogo). O jogo escreve direto na
  placa; nada é copiado a cada quadro, como no console.
- **O que mede:** RX 9070 XT, 2560x1440, Series X: 67,3 ms por quadro com cópias, 25,9 ms com a
  memória unificada (3 partidas cada). É a melhor prova que temos de que a cópia de memória é o maior
  custo do motor, e de que a fase 3 se paga.
- **Por que não serve como está:** depende de mexer no driver (Linux). No Windows nem a NVIDIA (sem
  `VK_EXT_map_memory_placed` no `vulkaninfo` deste PC) nem a AMD deixam pôr a memória da placa num
  endereço escolhido; o próprio projeto diz que NVIDIA e Intel não funcionam.
- **O que se aproveita:**
  - a ideia, feita do nosso lado: o XMem entrega VRAM visível pela CPU ao jogo (seção 4.1, variante
    com ReBAR);
  - o desenho do `crates/victory-gpu/src/um.rs` deles: o que vai para a VRAM e o que fica na RAM,
    memória "escondida" e "revelada" quando a CPU precisa ler, páginas sujas, espelhos só onde
    preciso;
  - a tentativa deles de implementar os métodos de criação de pipeline 0x1c8 e 0x218
    (`VICTORY_NATIVE_GRAPHICS`, `VICTORY_NATIVE_COMPUTE`), que hoje faltam e explicam partes de placas
    e letreiros; eles dizem que ainda não está pronta (rostos quebram).
- Eles também relatam que o jogo pode crashar nos primeiros minutos, no código dele. Pode ser o mesmo
  crash de `+0x1dac734` visto em placas AMD (não confirmado).

Qualquer coisa portada de lá leva o crédito ao lobomfz (VIctory-xmem) e ao Valhalla.

## 8. Referências públicas

Só leitura; baixar qualquer uma pede autorização, e código de terceiros não é compilado nem rodado
sem ela.

- Especificação Vulkan e as páginas de cada extensão (Khronos).
- vkd3d-proton (D3D12 sobre Vulkan, LGPL-2.1): o problema mais parecido com o nosso já resolvido.
- Valhalla-xmem / VIctory-xmem (GPL-3.0-or-later): memória unificada no Linux (seção 7.1).
- dxil-spirv (MIT): converte DXIL em SPIR-V. Atalho possível para a fase 2 (converter a saída
  atual em vez de esperar o emissor novo), se o usuário aprovar usar código de terceiros.
- Mesa RADV/ACO (MIT): conhecem em detalhe a GPU RDNA2 do console (comandos e instruções).
- Documentação do conjunto de instruções RDNA2 (AMD GPUOpen), DirectX-Specs.
- A documentação pública do GDK, e o GDK local como referência de comportamento. Nada do GDK entra
  no repositório (`asset-policy.md`).

## 9. Próximo passo

A fase 0, depois do teste atual do `places`. Ela não toca no jogo nem no backend D3D12: é um
exemplo à parte que responde se o caminho se paga.
