# Caderno da operação (modelo em branco)

[Runbooks](README.md)

O que só o dono sabe e que nenhuma documentação tem. **Copie esta página para fora do GitHub** (um documento privado ou a nota segura do gerenciador de senhas) e preencha lá. O repositório é público: aqui fica só o modelo, com exemplos inventados.

Escreva **onde** cada senha está, nunca a senha.

## Pessoas

| Papel | Quem | Como falar |
| --- | --- | --- |
| Dono, decide o que não está escrito | | |
| Opera no dia a dia | | |
| Entende de servidor | | |

## Endereços

| O quê | Endereço | Onde está a senha |
| --- | --- | --- |
| Painel | `https://painel.example.com` | cofre, item "Painel" |
| Telas | `https://tela.example.com` | não tem |
| Relay | `relay.example.com:7000` | cofre, item "Relay" |
| n8n | | |
| Domínio (quem registrou, quando vence) | | |
| Provedor das máquinas (conta, quem paga) | | |

## Máquinas

| Nome no painel | O que roda nela | Onde está | Como entrar | Pode reiniciar? |
| --- | --- | --- | --- | --- |
| `servidor-1` | robôs da Acme e da Beta | provedor tal | SSH, chave no cofre | à noite |
| | | | | |

## Clientes

| Começo do `job_key` | Cliente | O que entregamos, e até quando | Com quem falar | Se falhar |
| --- | --- | --- | --- | --- |
| `Acme_` | Acme (exemplo) | guias até o dia 20 | | avisar no mesmo dia |
| | | | | |

## Robôs que repetem

| `job_key` | Servidor | Quando | Quem criou (painel ou n8n) | Rodar duas vezes faz mal? |
| --- | --- | --- | --- | --- |
| `acme_guias` | `servidor-1` | dias úteis, 7h | painel | sim, entrega duas vezes |
| | | | | |

As repetições não vão no snapshot. Se o servidor se perder, é desta tabela que elas voltam: guarde o pedido de cada uma como modelo no painel.

## Segredos: onde estão e quem usa

| Segredo | Onde está guardado | Quem mais usa (troque lá também) | Última troca |
| --- | --- | --- | --- |
| Credencial do painel | | | |
| Token de cada servidor | | n8n | |
| Senha do snapshot | | | |

## Cópias

| O quê | Onde fica | De quanto em quanto tempo | Última vez que alguém testou restaurar |
| --- | --- | --- | --- |
| Snapshot do painel | | toda semana | |

## Datas

Vencimento de domínio, certificado, contrato, plano do provedor e certificado digital de cliente.

## O que só eu sabia

Manias de cada robô, portais que caem, dias ruins do mês, o que já deu errado.
