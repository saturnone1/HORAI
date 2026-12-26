/* Thin C shim over the RTI Connext DDS C API.
 *
 * Why a shim: the C API exposes DynamicData readers/writers and sequences through
 * header macros and by-value structs (DDS_SampleInfo, DDS_DynamicDataSeq). Re-declaring
 * those layouts by hand in Rust would silently break across Connext versions. This file
 * is compiled against the locally installed SDK headers (NDDSHOME) at build time; no SDK
 * header or binary is stored in this repository.
 *
 * Types, topics, QoS and entities all come from the user's XML (XML App Creation +
 * DynamicData), so no per-type code generation is involved.
 *
 * Ownership: every function returning a char* hands back a heap string that must be
 * released with sf_dds_free_string().
 */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "ndds/ndds_c.h"

struct sf_dds {
    DDS_DomainParticipant *participant;
};

static void set_err(char *err, size_t cap, const char *what, int rc) {
    if (err && cap) {
        snprintf(err, cap, "%s (DDS return code %d)", what, rc);
    }
}

void sf_dds_free_string(char *s) { free(s); }

/* Registers `xml_url` (e.g. file:///C:/x/app.xml) as the ONLY profile source (user, env and
 * resource profiles are ignored so the result is reproducible), then creates the participant
 * `config_name` ("Library::Participant") from it. Connext keeps one factory per process, so
 * all sessions in a process share the union of the URLs registered so far. */
struct sf_dds *sf_dds_open(const char *xml_url, const char *config_name, char *err, size_t err_cap) {
    DDS_DomainParticipantFactory *factory = DDS_DomainParticipantFactory_get_instance();
    struct DDS_DomainParticipantFactoryQos fq = DDS_DomainParticipantFactoryQos_INITIALIZER;
    DDS_ReturnCode_t rc;
    DDS_Long n;
    struct sf_dds *h;

    if (!factory) {
        set_err(err, err_cap, "cannot get DomainParticipantFactory", -1);
        return NULL;
    }
    rc = DDS_DomainParticipantFactory_get_qos(factory, &fq);
    if (rc != DDS_RETCODE_OK) {
        set_err(err, err_cap, "factory get_qos failed", (int)rc);
        return NULL;
    }
    fq.profile.ignore_user_profile = DDS_BOOLEAN_TRUE;
    fq.profile.ignore_environment_profile = DDS_BOOLEAN_TRUE;
    fq.profile.ignore_resource_profile = DDS_BOOLEAN_TRUE;
    n = DDS_StringSeq_get_length(&fq.profile.url_profile);
    {
        DDS_Long k;
        int known = 0;
        for (k = 0; k < n; ++k) {
            if (strcmp(*DDS_StringSeq_get_reference(&fq.profile.url_profile, k), xml_url) == 0) known = 1;
        }
        if (!known) {
            if (!DDS_StringSeq_ensure_length(&fq.profile.url_profile, n + 1, n + 1)) {
                DDS_DomainParticipantFactoryQos_finalize(&fq);
                set_err(err, err_cap, "cannot grow url_profile", -1);
                return NULL;
            }
            *DDS_StringSeq_get_reference(&fq.profile.url_profile, n) = DDS_String_dup(xml_url);
        }
        /* An already-registered URL must not be loaded twice (duplicate XML objects). */
        rc = known ? DDS_RETCODE_OK : DDS_DomainParticipantFactory_set_qos(factory, &fq);
    }
    DDS_DomainParticipantFactoryQos_finalize(&fq);
    if (rc != DDS_RETCODE_OK) {
        set_err(err, err_cap, "factory set_qos (profile URL) failed; check the XML is valid", (int)rc);
        return NULL;
    }

    h = (struct sf_dds *)calloc(1, sizeof(*h));
    if (!h) {
        set_err(err, err_cap, "out of memory", -1);
        return NULL;
    }
    h->participant = DDS_DomainParticipantFactory_create_participant_from_config(factory, config_name);
    if (!h->participant) {
        free(h);
        set_err(err, err_cap, "create_participant_from_config failed (name, XML or license)", -1);
        return NULL;
    }
    return h;
}

void sf_dds_close(struct sf_dds *h) {
    if (!h) return;
    DDS_DomainParticipantFactory *factory = DDS_DomainParticipantFactory_get_instance();
    if (h->participant) {
        DDS_DomainParticipant_delete_contained_entities(h->participant);
        DDS_DomainParticipantFactory_delete_participant(factory, h->participant);
    }
    free(h);
}

/* Parses `json` into a DynamicData of the writer's type and writes it. Returns 0 on success. */
int sf_dds_write_json(struct sf_dds *h, const char *writer_name, const char *json, char *err, size_t err_cap) {
    DDS_DataWriter *w = DDS_DomainParticipant_lookup_datawriter_by_name(h->participant, writer_name);
    DDS_DynamicDataWriter *dw;
    DDS_DynamicData *data;
    DDS_ReturnCode_t rc;

    if (!w) {
        set_err(err, err_cap, "no such data writer in the participant config", -1);
        return 1;
    }
    dw = DDS_DynamicDataWriter_narrow(w);
    if (!dw) {
        set_err(err, err_cap, "writer is not a DynamicData writer", -1);
        return 1;
    }
    data = DDS_DynamicDataWriter_create_data_w_property(dw, &DDS_DYNAMIC_DATA_PROPERTY_DEFAULT);
    if (!data) {
        set_err(err, err_cap, "cannot create DynamicData sample", -1);
        return 1;
    }
    rc = DDS_DynamicDataFormatter_from_json(data, json);
    if (rc != DDS_RETCODE_OK) {
        DDS_DynamicDataWriter_delete_data(dw, data);
        set_err(err, err_cap, "JSON does not match the topic type", (int)rc);
        return 1;
    }
    rc = DDS_DynamicDataWriter_write(dw, data, &DDS_HANDLE_NIL);
    DDS_DynamicDataWriter_delete_data(dw, data);
    if (rc != DDS_RETCODE_OK) {
        set_err(err, err_cap, "write failed", (int)rc);
        return 1;
    }
    return 0;
}

/* Takes at most one valid sample. Returns: 1 = sample (json_out set, free it), 0 = no data,
 * -1 = error. source_sec/source_nsec receive the sender's source timestamp. */
int sf_dds_take_json(struct sf_dds *h, const char *reader_name, char **json_out, int *source_sec,
                     unsigned int *source_nsec, char *err, size_t err_cap) {
    DDS_DataReader *r = DDS_DomainParticipant_lookup_datareader_by_name(h->participant, reader_name);
    DDS_DynamicDataReader *dr;
    struct DDS_DynamicDataSeq data_seq = DDS_SEQUENCE_INITIALIZER;
    struct DDS_SampleInfoSeq info_seq = DDS_SEQUENCE_INITIALIZER;
    DDS_ReturnCode_t rc;
    int result = 0;
    DDS_Long i, count;

    *json_out = NULL;
    if (!r) {
        set_err(err, err_cap, "no such data reader in the participant config", -1);
        return -1;
    }
    dr = DDS_DynamicDataReader_narrow(r);
    if (!dr) {
        set_err(err, err_cap, "reader is not a DynamicData reader", -1);
        return -1;
    }
    rc = DDS_DynamicDataReader_take(dr, &data_seq, &info_seq, 1, DDS_ANY_SAMPLE_STATE,
                                    DDS_ANY_VIEW_STATE, DDS_ANY_INSTANCE_STATE);
    if (rc == DDS_RETCODE_NO_DATA) return 0;
    if (rc != DDS_RETCODE_OK) {
        set_err(err, err_cap, "take failed", (int)rc);
        return -1;
    }
    count = DDS_DynamicDataSeq_get_length(&data_seq);
    for (i = 0; i < count && result == 0; ++i) {
        struct DDS_SampleInfo *info = DDS_SampleInfoSeq_get_reference(&info_seq, i);
        if (!info->valid_data) continue; /* liveliness/dispose notification, no payload */
        DDS_DynamicData *d = DDS_DynamicDataSeq_get_reference(&data_seq, i);
        DDS_UnsignedLong size = 0;
        char *buf;
        /* First call with a NULL buffer only reports the required size. */
        DDS_DynamicDataFormatter_to_json(d, NULL, &size, 0);
        buf = (char *)malloc(size + 1);
        if (!buf) {
            set_err(err, err_cap, "out of memory", -1);
            result = -1;
            break;
        }
        if (DDS_DynamicDataFormatter_to_json(d, buf, &size, 0) != DDS_RETCODE_OK) {
            free(buf);
            set_err(err, err_cap, "to_json failed", -1);
            result = -1;
            break;
        }
        *json_out = buf;
        *source_sec = (int)info->source_timestamp.sec;
        *source_nsec = (unsigned int)info->source_timestamp.nanosec;
        result = 1;
    }
    DDS_DynamicDataReader_return_loan(dr, &data_seq, &info_seq);
    return result;
}

/* Number of remote readers currently matched with the writer, or -1. */
int sf_dds_writer_matched(struct sf_dds *h, const char *writer_name) {
    DDS_DataWriter *w = DDS_DomainParticipant_lookup_datawriter_by_name(h->participant, writer_name);
    struct DDS_PublicationMatchedStatus st = DDS_PublicationMatchedStatus_INITIALIZER;
    if (!w) return -1;
    if (DDS_DataWriter_get_publication_matched_status(w, &st) != DDS_RETCODE_OK) return -1;
    return (int)st.current_count;
}

/* Number of remote writers currently matched with the reader, or -1. */
int sf_dds_reader_matched(struct sf_dds *h, const char *reader_name) {
    DDS_DataReader *r = DDS_DomainParticipant_lookup_datareader_by_name(h->participant, reader_name);
    struct DDS_SubscriptionMatchedStatus st = DDS_SubscriptionMatchedStatus_INITIALIZER;
    if (!r) return -1;
    if (DDS_DataReader_get_subscription_matched_status(r, &st) != DDS_RETCODE_OK) return -1;
    return (int)st.current_count;
}

const char *sf_dds_shim_version(void) { return "sf-dds-shim/1 (RTI Connext C API)"; }
