#include "mms_server_internal.h"

#if !defined(MMS_OBTAIN_FILE_SERVICE) || MMS_OBTAIN_FILE_SERVICE != 0
#error "MMS obtain-file support must remain disabled"
#endif

// In v1.6.3 the connection destructor still calls this function when the
// obtain-file service is compiled out. No upload tasks can exist.
void mmsServerConnection_stopFileUploadTasks(MmsServerConnection connection)
{
    (void) connection;
}
