# Project-Opti

Roda o seu próprio dump de Xbox Series do jogo no PC com Windows, num exe só.
*Runs your own Xbox Series dump of the game on a Windows PC, from a single exe.*

**[Baixe o `opti-vicity.exe` na release mais recente](https://github.com/FlaMeCr0Wn/opti-vicity/releases/latest)**,
coloque numa pasta própria e abra. O launcher cuida do resto e explica cada passo; o botão **Leia-me** dentro dele
tem o resumo.

> Este repositório não tem nada do jogo. Você precisa do seu próprio dump.
> Sem vínculo com a desenvolvedora ou a distribuidora do jogo.

## O que tem

- Launcher de uma janela que traduz e prepara os shaders uma vez e abre o jogo.
- AMD FSR 3.1 e FSR 3 (geração de quadros, qualquer placa) e NVIDIA DLSS (RTX); os arquivos são baixados pelo launcher
  dos sites da AMD e da NVIDIA.
- Opções no jogo (F1), painel de desempenho (F10), mouse e teclado.

## Requisitos

Windows 11, placa com DirectX 12, 32 GB de RAM recomendado.

## Compilar

Rust e as ferramentas de C++ do Visual Studio 2022 com o Windows SDK:

```powershell
cargo build --release --locked -p opti-vicity
```

O resultado é `target\release\opti-vicity.exe`: launcher e motor no mesmo arquivo.

## Licença

GPL-3.0-or-later ([LICENSE](LICENSE)); o texto e os créditos também estão no botão Leia-me do launcher.
