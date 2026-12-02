use serde_json::{Value, json};

pub(crate) fn document() -> Value {
    const REPO: &str = "https://github.com/KiaroSama/Numera-Browser";
    const EVM: &str = "0x0Bd0BA443a8B9cf15922bf7f0Bb0a4b495fD06Ef";
    let wallets: Vec<_> = [
        ("Bitcoin (BTC)", "Bitcoin", "bc1qmth5m03pu5hujw5xw5jmywam3jj3sqwqupesdt"),
        ("USDT, BNB, USDC, etc.", "BEP20", EVM),
        ("USDT, TRX, USDC, etc.", "TRC20", "TWBA3xFTqgZAeAYMxqo85xWnzvty3DcAhw"),
        ("Ethereum (ETH)", "ERC20", EVM),
        ("TON", "TON", "UQCN8Umo_OfOWqImZetQsrNStPcmLkMAKajFyiCOhso23NDb"),
        ("Litecoin (LTC)", "Litecoin", "ltc1qntqnnrunadurnw4cshv3qgspywrueyyeyngwuy"),
        ("Solana (SOL)", "Solana", "7B2wkczUjmkDhETwQuknBL8sUsbuV7nErxc317TmQuwR"),
        ("Polygon (POL)", "Polygon", EVM),
    ].into_iter().map(|(currency, network, address)| json!({"currency":currency,"network":network,"address":address})).collect();
    json!({"project":"Numera Browser", "version":env!("CARGO_PKG_VERSION"), "repository":REPO,
        "docs":format!("{REPO}#readme"), "issues":format!("{REPO}/issues"),
        "thank_you":"Thanks for using Numera Browser. If it helps you, donations are appreciated.", "wallets":wallets})
}

#[cfg(test)]
mod tests {
    #[test]
    fn support_wallets_match_the_readme_table() {
        let readme = include_str!("../../README.md")
            .split("## Donate\n")
            .nth(1)
            .expect("Donate section");
        let document = super::document();
        let wallets = document["wallets"].as_array().expect("Wallets");
        assert_eq!(wallets.len(), 8);
        for wallet in wallets {
            assert!(readme.contains(&format!(
                "| {} | {} | `{}` |",
                wallet["currency"].as_str().expect("Currency"),
                wallet["network"].as_str().expect("Network"),
                wallet["address"].as_str().expect("Address")
            )));
        }
    }
}
