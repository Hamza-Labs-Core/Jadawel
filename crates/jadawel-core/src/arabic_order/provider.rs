// SPDX-License-Identifier: MPL-2.0
//! Gives `icu_collator` the rules of Arabic without those of the other languages.
use super::tables;
use icu_collator::provider::{
    Baked, CollationData, CollationDiacriticsV1, CollationJamoV1, CollationMetadataV1,
    CollationReordering, CollationReorderingV1, CollationRootV1, CollationSpecialPrimariesV1,
    CollationTailoringV1,
};
use icu_collections::codepointtrie::CodePointTrie;
use icu_normalizer::provider::{Baked as Normalizer, NormalizerNfdDataV1, NormalizerNfdTablesV1};
use icu_provider::prelude::*;
use zerovec::ZeroVec;

pub(super) struct OnlyArabic;

/// What is the same for all languages comes from the library.
macro_rules! from_library {
    ($library:expr, $($marker:ty),+) => {
        $(impl DataProvider<$marker> for OnlyArabic {
            fn load(&self, request: DataRequest) -> Result<DataResponse<$marker>, DataError> {
                $library.load(request)
            }
        })+
    };
}

from_library!(
    Baked,
    CollationRootV1,
    CollationJamoV1,
    CollationSpecialPrimariesV1
);
from_library!(Normalizer, NormalizerNfdDataV1, NormalizerNfdTablesV1);

fn answer<M: DataMarker>(payload: DataPayload<M>) -> Result<DataResponse<M>, DataError> {
    Ok(DataResponse {
        metadata: Default::default(),
        payload,
    })
}

impl DataProvider<CollationMetadataV1> for OnlyArabic {
    fn load(&self, request: DataRequest) -> Result<DataResponse<CollationMetadataV1>, DataError> {
        // English uses the root order, with no tailoring or script reordering.
        let data = if request.id.locale.language == icu_locale_core::langid!("ar").language {
            Baked::COLLATION_METADATA_V1_AR
        } else {
            Baked::COLLATION_METADATA_V1_UND
        };
        answer(DataPayload::from_static_ref(data))
    }
}

impl DataProvider<CollationDiacriticsV1> for OnlyArabic {
    fn load(&self, _: DataRequest) -> Result<DataResponse<CollationDiacriticsV1>, DataError> {
        answer(DataPayload::from_static_ref(
            Baked::COLLATION_DIACRITICS_V1_UND,
        ))
    }
}

impl DataProvider<CollationTailoringV1> for OnlyArabic {
    fn load(&self, _: DataRequest) -> Result<DataResponse<CollationTailoringV1>, DataError> {
        let trie = CodePointTrie::try_new(
            tables::HEADER,
            ZeroVec::parse_bytes(tables::INDEX).map_err(broken)?,
            ZeroVec::parse_bytes(tables::DATA).map_err(broken)?,
        );
        answer(DataPayload::from_owned(CollationData {
            trie: trie.map_err(broken)?,
            ces: ZeroVec::parse_bytes(tables::ELEMENTS).map_err(broken)?,
            ce32s: ZeroVec::parse_bytes(tables::SHORT_ELEMENTS).map_err(broken)?,
            contexts: ZeroVec::parse_bytes(tables::CONTEXTS).map_err(broken)?,
        }))
    }
}

impl DataProvider<CollationReorderingV1> for OnlyArabic {
    fn load(&self, _: DataRequest) -> Result<DataResponse<CollationReorderingV1>, DataError> {
        answer(DataPayload::from_owned(CollationReordering {
            min_high_no_reorder: tables::NOT_ORDERED_FROM,
            reorder_table: ZeroVec::parse_bytes(tables::ORDER).map_err(broken)?,
            reorder_ranges: ZeroVec::new(),
        }))
    }
}

fn broken<E>(_: E) -> DataError {
    DataError::custom("the rules for Arabic cannot be read")
}

#[cfg(test)]
mod tests {
    use super::*;
    use icu_locale_core::locale;

    /// When this fails after an update of `icu_collator`, run `update_tables.py`.
    #[test]
    fn the_tables_are_those_of_the_library() {
        let arabic = locale!("ar").into();
        let request = DataRequest {
            id: DataIdentifierBorrowed::for_locale(&arabic),
            ..Default::default()
        };
        macro_rules! same {
            ($request:expr, $($marker:ty),+) => {
                $(
                    let own: DataPayload<$marker> = OnlyArabic.load($request).unwrap().payload;
                    let library: DataPayload<$marker> = Baked.load($request).unwrap().payload;
                    assert!(own.get() == library.get(), stringify!($marker));
                )+
            };
        }
        same!(
            request,
            CollationTailoringV1,
            CollationReorderingV1,
            CollationMetadataV1
        );
        // All languages but three share this one, and the library asks for it by no name.
        same!(DataRequest::default(), CollationDiacriticsV1);
    }
}
