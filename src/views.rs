//! The request for what a document says, beside those of the protocol: `srpls/model`. It is answered
//! with `null` if the document is not open.

use serde_json::Value;
use std::io::Write;

use crate::tree::Tree;
use crate::{model, Server};

impl<W: Write> Server<W> {
    /// The answer to the request, or `None` if it is another one. It is JSON that is written as it
    /// is: a big config has a big one.
    pub fn view(&self, method: &str, params: &Value) -> Option<Result<String, (i32, String)>> {
        if method != "srpls/model" {
            return None;
        }
        let uri = params["textDocument"]["uri"].as_str().unwrap_or("");
        let Some(doc) = self.docs.get(uri) else { return Some(Ok("null".to_owned())) };
        let yang = self.model_of(uri);
        let tree = Tree::new(self.nos, &doc.text, yang.as_ref().map(|yang| yang.schema.root()));
        Some(serde_json::to_string(&model::model(&tree)).map_err(|error| (-32603, error.to_string())))
    }
}
