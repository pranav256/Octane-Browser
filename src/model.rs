use reqwest::blocking::Client;
use serde_json::{Value, json};
use std::{io::Read, time::Duration};

#[derive(Clone)]
pub struct Config {
    endpoint: String,
    key: Option<String>,
    pub model: String,
}

impl Config {
    pub fn provider(&self) -> String {
        url::Url::parse(&self.endpoint)
            .map(|url| url.origin().ascii_serialization())
            .unwrap_or_default()
    }
    pub fn from_env() -> Result<Self, String> {
        let endpoint=std::env::var("OCTANE_MODEL_ENDPOINT").map_err(|_|"Provider not configured. Set OCTANE_MODEL_ENDPOINT and OCTANE_MODEL before launching Octane.")?;
        let url = url::Url::parse(&endpoint).map_err(|_| "Invalid model endpoint.")?;
        let loopback = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
        if url.host_str().is_none()
            || (url.scheme() != "https" && !(url.scheme() == "http" && loopback))
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
        {
            return Err("Model endpoint must be HTTPS (or loopback HTTP) without URL credentials or query parameters.".into());
        }
        let model = std::env::var("OCTANE_MODEL").map_err(|_| "OCTANE_MODEL is not configured.")?;
        if model.trim().is_empty() {
            return Err("OCTANE_MODEL is empty.".into());
        }
        Ok(Self {
            endpoint,
            model,
            key: std::env::var("OCTANE_MODEL_API_KEY").ok(),
        })
    }

    pub fn client(&self) -> Result<Client, String> {
        Client::builder()
            .timeout(Duration::from_secs(60))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|_| "Cannot initialize model connection.".into())
    }

    pub fn complete(&self, client: &Client, messages: &[Value]) -> Result<Value, String> {
        let tools:Vec<_>=crate::agent::tools().as_array().expect("static tools").iter().map(|t|json!({"type":"function","function":{"name":t["name"],"description":t["description"],"parameters":t["inputSchema"]}})).collect();
        let mut request=client.post(&self.endpoint).json(&json!({"model":self.model,"messages":messages,"tools":tools,"tool_choice":"auto","max_tokens":1800}));
        if let Some(key) = &self.key {
            request = request.bearer_auth(key);
        }
        let response = request
            .send()
            .map_err(|_| "Model request failed or timed out; no automatic retry was sent.")?;
        if !response.status().is_success() {
            return Err(format!(
                "Model returned HTTP {}. Check your provider configuration and quota.",
                response.status().as_u16()
            ));
        }
        let mut bytes = vec![];
        response
            .take(1024 * 1024 + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| "Cannot read model response.")?;
        if bytes.len() > 1024 * 1024 {
            return Err("Model response exceeded 1 MB.".into());
        }
        serde_json::from_slice(&bytes).map_err(|_| "Model response was not valid JSON.".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{BufRead, BufReader, Write},
        net::TcpListener,
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        },
    };

    fn provider(responses: Vec<Value>) -> (Config, std::thread::JoinHandle<()>) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let endpoint = format!(
            "http://{}/v1/chat/completions",
            listener.local_addr().unwrap()
        );
        let worker = std::thread::spawn(move || {
            for response in responses {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                let mut reader = BufReader::new(&mut stream);
                let mut line = String::new();
                let mut length = 0;
                loop {
                    line.clear();
                    reader.read_line(&mut line).unwrap();
                    if line == "\r\n" {
                        break;
                    }
                    if let Some((name, value)) = line.split_once(':')
                        && name.eq_ignore_ascii_case("content-length")
                    {
                        length = value.trim().parse::<usize>().unwrap();
                    }
                }
                assert!(length < 1024 * 1024);
                let mut bytes = vec![0; length];
                reader.read_exact(&mut bytes).unwrap();
                let request: Value = serde_json::from_slice(&bytes).unwrap();
                assert_eq!(request["model"], "octane-test");
                assert!(request["tools"].as_array().unwrap().len() >= 6);
                let body = response.to_string();
                write!(stream,"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",body.len(),body).unwrap();
            }
        });
        (
            Config {
                endpoint,
                key: None,
                model: "octane-test".into(),
            },
            worker,
        )
    }

    fn request_tool() -> Value {
        json!({"choices":[{"message":{"role":"assistant","content":null,"tool_calls":[{"id":"read","type":"function","function":{"name":"browser_read","arguments":"{}"}}]}}]})
    }

    #[test]
    fn agent_uses_observations_and_stops_after_denial() {
        let (config, server) = provider(vec![
            request_tool(),
            json!({"choices":[{"message":{"role":"assistant","content":"Read the fixture."}}]}),
        ]);
        let mut calls = 0;
        let result = crate::agent::run(
            "Read this page".into(),
            config,
            Arc::new(AtomicBool::new(false)),
            |action| {
                assert_eq!(action.tool, "browser_read");
                calls += 1;
                Ok(json!({"text":"Fixture observation"}))
            },
            |_| {},
        )
        .unwrap();
        assert_eq!(result, "Read the fixture.");
        assert_eq!(calls, 1);
        server.join().unwrap();

        let (config, server) = provider(vec![request_tool()]);
        let result = crate::agent::run(
            "Read".into(),
            config,
            Arc::new(AtomicBool::new(false)),
            |_| Err("Denied by the human.".into()),
            |_| {},
        );
        assert!(result.unwrap_err().contains("Denied by the human"));
        server.join().unwrap();
    }

    #[test]
    fn agent_budget_and_cancel_are_enforced() {
        let (config, server) = provider(vec![request_tool(); crate::agent::MAX_STEPS]);
        let mut calls = 0;
        let cancelled = Arc::new(AtomicBool::new(false));
        let result = crate::agent::run(
            "Read repeatedly".into(),
            config.clone(),
            cancelled.clone(),
            |_| {
                calls += 1;
                Ok(json!({}))
            },
            |_| {},
        );
        assert!(result.unwrap_err().contains("12-round"));
        assert_eq!(calls, 12);
        server.join().unwrap();
        cancelled.store(true, Ordering::SeqCst);
        let result = crate::agent::run(
            "Stop".into(),
            config,
            cancelled,
            |_| panic!("cancelled task executed a tool"),
            |_| {},
        );
        assert_eq!(result.unwrap_err(), "Stopped by you.");
    }
}
