//! Original native UI call data, recovered from the verified local image.
//! Inspecting these tables does not initialize the application or run Flow.
use crate::{Result, sha256};
use serde_json::{Value as Json, json};

const IMAGE_SHA256: &str = "de86d0d44ba52271f884d8c17557332757f3589431e7b9c330dd7bfd9c1f8e11";
struct Image<'a>(&'a [u8]);
impl Image<'_> {
    fn bytes(&self, address: u32, length: usize) -> Result<&[u8]> {
        let offset = address
            .checked_sub(0x82000000)
            .ok_or("native UI address below image")? as usize;
        let end = offset
            .checked_add(length)
            .ok_or("native UI range overflow")?;
        self.0
            .get(offset..end)
            .ok_or("native UI range outside image".into())
    }
    fn word(&self, address: u32) -> Result<u32> {
        Ok(u32::from_be_bytes(
            self.bytes(address, 4)?.try_into().expect("four bytes"),
        ))
    }
    fn string(&self, address: u32) -> Result<Option<String>> {
        if address == 0 {
            return Ok(None);
        }
        let mut value = String::new();
        for i in 0..1024 {
            let address = address
                .checked_add(i)
                .ok_or("native UI string address overflow")?;
            let byte = self.bytes(address, 1)?[0];
            if byte == 0 {
                return Ok(Some(value));
            }
            if !(32..=126).contains(&byte) {
                return Err("non-ASCII native UI string".into());
            }
            value.push(char::from(byte));
        }
        Err("unterminated native UI string".into())
    }
}

pub fn inspect_flow(image: &[u8]) -> Result<Json> {
    if sha256(image) != IMAGE_SHA256 {
        return Err("unrecognized native image; Flow offsets cannot be applied".into());
    }
    let image = Image(image);
    let prefix = image
        .string(0x822643d8)?
        .ok_or("missing native URL prefix")?;
    let null_string = image
        .string(0x820ef984)?
        .ok_or("missing native null string")?;
    if image.string(0x822643e8)?.as_deref() != Some("%s%s") {
        return Err("unrecognized original template URL format".into());
    }
    let mut templates = Vec::new();
    for index in 0..145_u32 {
        let address = 0x82d6de98 + index * 16;
        let name = image
            .string(image.word(address)?)?
            .ok_or("null template name")?;
        let filename = image.string(image.word(address + 4)?)?;
        let screen_type = image.word(address + 12)?;
        let type_string = image
            .string(
                0x822643f0
                    + if (1..=7).contains(&screen_type) {
                        screen_type * 4
                    } else {
                        0
                    },
            )?
            .ok_or("null screen type string")?;
        // Actual bare narrow %s path 829F7318 substitutes its original string
        // at 820EF984 for NULL. No host snprintf behavior is assumed.
        let url = format!("{prefix}{}", filename.as_deref().unwrap_or(&null_string));
        if url.len() >= 256 {
            return Err("native URL exceeds original formatter capacity".into());
        }
        templates.push(json!({"index":index,"address":address,"record_sha256":sha256(image.bytes(address,16)?),"name":name,"filename":filename,"unused_word":image.word(address+8)?,"screen_type":screen_type,"screen_type_argument":type_string,"url_argument":url,"null_filename_formatting_resolved":true}));
    }
    let mut inputs = Vec::new();
    for index in 0..56_u32 {
        let address = 0x82d6d828 + index * 20;
        let words = (0..5)
            .map(|i| image.word(address + i * 4))
            .collect::<Result<Vec<_>>>()?;
        inputs.push(json!({"index":index,"address":address,"words":words,"name":image.string(words[1])?,"index_argument":index.to_string()}));
    }
    let callback_name = image
        .string(image.word(0x82d6dcc4)?)?
        .ok_or("null template callback")?;
    let ranges = [
        (0x824ef4e0, 44),
        (0x8233e528, 140),
        (0x8250adf8, 700),
        (0x824eb928, 96),
        (0x8280fda8, 148),
        (0x8280fcd8, 208),
        (0x8280fb30, 424),
        (0x82817148, 324),
        (0x82818fa8, 1088),
        (0x82811480, 1236),
        (0x827fe290, 2568),
        (0x827fec98, 176),
        (0x828c5d60, 8),
        (0x828782b0, 8),
        (0x82509300, 1788),
        (0x8240b090, 140),
    ];
    let native_ranges = ranges.into_iter().map(|(address,length)| Ok(json!({"address":address,"length":length,"sha256":sha256(image.bytes(address,length)?)}))).collect::<Result<Vec<_>>>()?;
    Ok(
        json!({"format":"skate2-native-flow-contract-v2","image_sha256":IMAGE_SHA256,"executed":false,"native_flow_complete":false,"renderer_submission":false,"template_callback":callback_name,"template_table_sha256":sha256(image.bytes(0x82d6de98,145*16)?),"templates":templates,"input_enums":inputs,"native_ranges":native_ranges,"null_filename":{"fallback_address":0x820ef984_u32,"fallback":null_string,"helper":0x829f7318_u32,"scope":"Verified original bare narrow %s static path; formatter not executed by this inspection"},"singleton":{"cell":0x82d8ec3c_u32,"initial_image_value":image.word(0x82d8ec3c)?,"accessor":0x8233e528_u32,"allocation_bytes":9744,"constructor":0x82509300_u32,"runtime_state_verified":false},"prerequisites":["original singleton construction and its subsystem side effects","live APT interpreter and native invocation context","root movie input/configuration functions","post-registration resource/configuration callbacks"],"limitation":"Exact static call data only. Initial image cells do not establish current runtime state. Null formatting follows the original bare narrow string helper; other format specifications are not implemented."}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn native_ui_reads_reject_foreign_images_and_bad_ranges() {
        assert!(inspect_flow(&[0; 16]).is_err());
        let image = Image(b"Name\0\xff");
        assert_eq!(image.string(0).unwrap(), None);
        assert_eq!(image.string(0x82000000).unwrap(), Some("Name".into()));
        assert!(image.string(0x82000005).is_err());
        assert!(image.bytes(0x81ffffff, 1).is_err());
        assert!(image.bytes(0x82000005, 4).is_err());
        assert!(Image(b"unterminated").string(0x82000000).is_err());
    }
}
