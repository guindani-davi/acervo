//! Recursos do Graph, só com os campos que o Acervo usa.

use serde::Deserialize;

/// `GET /me`.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct User {
    pub id: String,
    #[serde(default)]
    pub display_name: Option<String>,
    /// Em contas pessoais, é o e-mail de login.
    #[serde(default)]
    pub user_principal_name: Option<String>,
    #[serde(default)]
    pub mail: Option<String>,
}

impl User {
    /// O e-mail que identifica a conta para a pessoa.
    pub fn email(&self) -> String {
        self.mail
            .clone()
            .or_else(|| self.user_principal_name.clone())
            .unwrap_or_else(|| self.id.clone())
    }
}

/// `GET /me/drive`.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Drive {
    pub id: String,
    #[serde(default)]
    pub drive_type: Option<String>,
    #[serde(default)]
    pub quota: Option<Quota>,
}

#[derive(Debug, Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Quota {
    #[serde(default)]
    pub total: u64,
    #[serde(default)]
    pub used: u64,
    #[serde(default)]
    pub remaining: u64,
    #[serde(default)]
    pub deleted: u64,
}

/// Um arquivo ou pasta.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DriveItem {
    pub id: String,
    /// Itens apagados no delta podem vir sem nome.
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub last_modified_date_time: Option<String>,
    #[serde(default)]
    pub folder: Option<FolderFacet>,
    #[serde(default)]
    pub file: Option<FileFacet>,
    #[serde(default)]
    pub parent_reference: Option<ParentReference>,
    /// Presente nos resultados do delta quando o item foi apagado.
    #[serde(default)]
    pub deleted: Option<serde_json::Value>,
    /// Presente só no item raiz do OneDrive.
    #[serde(default)]
    pub root: Option<serde_json::Value>,
    /// Versão do item, para gravar só se ninguém mudou antes (`If-Match`). O delta não pede.
    #[serde(default, rename = "eTag")]
    pub e_tag: Option<String>,
    /// Versão do conteúdo: muda quando o conteúdo muda, não ao renomear ou mover.
    #[serde(default, rename = "cTag")]
    pub c_tag: Option<String>,
}

impl DriveItem {
    pub fn is_folder(&self) -> bool {
        self.folder.is_some() || self.root.is_some()
    }

    pub fn is_deleted(&self) -> bool {
        self.deleted.is_some()
    }

    pub fn parent_id(&self) -> Option<&str> {
        self.parent_reference.as_ref()?.id.as_deref()
    }

    pub fn hashes(&self) -> Option<&Hashes> {
        self.file.as_ref()?.hashes.as_ref()
    }
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FolderFacet {
    #[serde(default)]
    pub child_count: u64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileFacet {
    #[serde(default)]
    pub mime_type: Option<String>,
    #[serde(default)]
    pub hashes: Option<Hashes>,
}

/// Hashes do conteúdo. Quais vêm em contas pessoais varia; o índice registra o que chegar.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Hashes {
    #[serde(default)]
    pub crc32_hash: Option<String>,
    #[serde(default)]
    pub sha1_hash: Option<String>,
    #[serde(default)]
    pub quick_xor_hash: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ParentReference {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub drive_id: Option<String>,
}

/// Uma página do delta: os itens que mudaram e o link para continuar (`next_link`) ou, na
/// última página, o link para a próxima sincronização (`delta_link`).
#[derive(Debug, Deserialize)]
pub struct DeltaPage {
    pub value: Vec<DriveItem>,
    #[serde(rename = "@odata.nextLink", default)]
    pub next_link: Option<String>,
    #[serde(rename = "@odata.deltaLink", default)]
    pub delta_link: Option<String>,
}

/// Sessão de upload em blocos (`createUploadSession`). O link já é autenticado e vale alguns
/// dias: dá para continuar o envio depois de reabrir o app.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UploadSession {
    pub upload_url: String,
    #[serde(default)]
    pub next_expected_ranges: Vec<String>,
}

impl UploadSession {
    /// Onde o envio deve continuar: o começo do primeiro trecho que falta (`"1024-"`).
    pub fn next_offset(&self) -> Option<u64> {
        next_offset(&self.next_expected_ranges)
    }
}

pub(crate) fn next_offset(ranges: &[String]) -> Option<u64> {
    ranges
        .iter()
        .filter_map(|range| range.split('-').next()?.trim().parse().ok())
        .min()
}

/// Página de uma coleção (`value` + `@odata.nextLink`).
#[derive(Debug, Deserialize)]
pub(crate) struct Page<T> {
    pub value: Vec<T>,
    #[serde(rename = "@odata.nextLink", default)]
    pub next_link: Option<String>,
}

/// Corpo de erro do Graph: `{ "error": { "code", "message" } }`.
#[derive(Debug, Deserialize)]
pub(crate) struct ApiErrorBody {
    pub error: ApiErrorDetail,
}

#[derive(Debug, Deserialize)]
pub(crate) struct ApiErrorDetail {
    #[serde(default)]
    pub code: String,
    #[serde(default)]
    pub message: String,
}
