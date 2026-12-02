use super::*;

const REPO: &str = "https://github.com/KiaroSama/Numera-Browser";
const WALLETS: [(&str, &str, &str); 8] = [
    (
        "Bitcoin (BTC)",
        "Bitcoin",
        "bc1qmth5m03pu5hujw5xw5jmywam3jj3sqwqupesdt",
    ),
    (
        "USDT, BNB, USDC, etc.",
        "BEP20",
        "0x0Bd0BA443a8B9cf15922bf7f0Bb0a4b495fD06Ef",
    ),
    (
        "USDT, TRX, USDC, etc.",
        "TRC20",
        "TWBA3xFTqgZAeAYMxqo85xWnzvty3DcAhw",
    ),
    (
        "Ethereum (ETH)",
        "ERC20",
        "0x0Bd0BA443a8B9cf15922bf7f0Bb0a4b495fD06Ef",
    ),
    (
        "TON",
        "TON",
        "UQCN8Umo_OfOWqImZetQsrNStPcmLkMAKajFyiCOhso23NDb",
    ),
    (
        "Litecoin (LTC)",
        "LTC",
        "ltc1qntqnnrunadurnw4cshv3qgspywrueyyeyngwuy",
    ),
    (
        "Solana (SOL)",
        "Solana",
        "7B2wkczUjmkDhETwQuknBL8sUsbuV7nErxc317TmQuwR",
    ),
    (
        "Polygon (POL)",
        "Polygon",
        "0x0Bd0BA443a8B9cf15922bf7f0Bb0a4b495fD06Ef",
    ),
];

pub(super) fn help(a: &App) -> String {
    let version = s(&a.config, "version");
    let version = if version.is_empty() {
        env!("CARGO_PKG_VERSION")
    } else {
        version
    };
    let mut html = format!(
        r#"<div class="ps-help">
<section class="ps-help-card" aria-labelledby="ps-help-title">
<header class="ps-help-header"><h1 class="ps-view-title" id="ps-help-title">Help &amp; Documentation</h1><span>Numera Browser v{}</span></header>
<p>Open the desktop app, wait for <strong>Engine online</strong>, then create and launch a profile. The dashboard, CLI, HTTP API and MCP tools work with the same local engine.</p>
<p>Press <kbd>Ctrl</kbd> or <kbd>Cmd</kbd> + <kbd>K</kbd> to open the command palette.</p>
<nav class="ps-help-links" aria-label="Numera Browser resources">"#,
        escape(version)
    );
    for (label, suffix) in [
        ("GitHub repository", ""),
        ("Documentation", "#readme"),
        ("Releases", "/releases"),
        ("Issue tracker", "/issues"),
    ] {
        let _ = write!(
            html,
            r#"<a class="ps-btn ghost" href="{REPO}{suffix}" target="_blank" rel="noopener noreferrer">{label}</a>"#
        );
    }
    html.push_str(
        r#"</nav></section>
<section class="ps-help-card" aria-labelledby="ps-donate-title">
<h2 id="ps-donate-title">Support &amp; Donate</h2>
<p>Thank you for using Numera Browser. If this project saves you time or helps your work, optional donations help support ongoing maintenance and signed releases.</p>
<p>Match the network before sending a donation.</p>
<table class="ps-donate-table">
<caption class="ps-sr-only">Donation wallet addresses</caption>
<thead><tr><th scope="col">Currency / Network</th><th scope="col">Address</th></tr></thead>
<tbody>"#,
    );
    for (currency, network, address) in WALLETS {
        let _ = write!(
            html,
            r#"<tr><th scope="row">{currency}<span>{network}</span></th><td><div class="ps-donate-address"><code>{address}</code><button type="button" id="copy-wallet-{network}" class="ps-btn ghost" data-action="copy-text" data-id="{address}" aria-label="Copy {currency} address on {network}">{}Copy</button></div></td></tr>"#,
            icon("clone")
        );
    }
    html.push_str("</tbody></table></section></div>");
    html
}
